//! A bounded, searchable view of configured shortcuts. Update the list and
//! Ctrl+K from the same safe records. All signal closures can retain the
//! model, which only holds weak handles back to the GTK tree.

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::NiriKeybind;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    domains::notifications_keybinds::set_flow_children_unfocusable,
    domains::{
        DomainCoordinator, build_list, clear_box_children, configure_ellipsize, make_pill_button,
    },
    i18n_helpers::{localize_keybind_category, localize_keybind_title, localize_keychord_badge},
};

const PAGE: usize = 240;

pub(super) struct Matrix {
    loc: UiLocale,
    rows: RefCell<Vec<NiriKeybind>>,
    selected: RefCell<Option<String>>,
    limit: Cell<usize>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    pills: glib::WeakRef<gtk4::FlowBox>,
    content: glib::WeakRef<gtk4::Box>,
    count: glib::WeakRef<gtk4::Label>,
    hero: glib::WeakRef<gtk4::Label>,
}

impl Matrix {
    pub fn build(
        loc: UiLocale,
        body: &gtk4::Box,
        header: &gtk4::Box,
        hero: &gtk4::Label,
        coord: &DomainCoordinator,
        initial: &[NiriKeybind],
    ) -> Rc<Self> {
        let count = gtk4::Label::new(None);
        count.add_css_class("nd-badge");
        count.add_css_class("nd-tabular");
        header.append(&count);

        let search = gtk4::SearchEntry::builder()
            .placeholder_text(tr(
                loc,
                "搜索按键、标题或分类",
                "Search by key, title or category",
            ))
            .hexpand(true)
            .build();
        search.set_search_delay(160);
        search.update_property(&[gtk4::accessible::Property::Label(tr(
            loc,
            "搜索全局快捷键",
            "Search global shortcuts",
        ))]);
        body.append(&search);
        let pills = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .max_children_per_line(8)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        body.append(&pills);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(440)
            .hexpand(true)
            .vexpand(true)
            .build();
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        content.set_hexpand(true);
        scroll.set_child(Some(&content));
        body.append(&scroll);
        let model = Rc::new(Self {
            loc,
            rows: RefCell::new(Vec::new()),
            selected: RefCell::new(None),
            limit: Cell::new(PAGE),
            search: search.downgrade(),
            pills: pills.downgrade(),
            content: content.downgrade(),
            count: count.downgrade(),
            hero: hero.downgrade(),
        });
        let owner = model.clone();
        search.connect_search_changed(move |_| {
            owner.limit.set(PAGE);
            owner.draw();
        });
        let weak = Rc::downgrade(&model);
        let navigate = Rc::downgrade(&coord.navigate_card_hook);
        *coord.inspect_keybind_hook.borrow_mut() = Some(Rc::new(move |chord| {
            let Some(view) = weak.upgrade() else { return };
            view.select(None);
            if let Some(entry) = view.search.upgrade() {
                entry.set_text(chord)
            }
            let navigate = navigate.upgrade().and_then(|hook| hook.borrow().clone());
            if let Some(navigate) = navigate {
                navigate(StudioTab::NotificationsKeybinds, "keybinds-table")
            }
        }));
        model.replace(initial);
        model
    }

    pub fn replace(self: &Rc<Self>, rows: &[NiriKeybind]) {
        if let Some(hero) = self.hero.upgrade() {
            hero.set_text(&format!(
                "{} {}",
                rows.len(),
                tr(self.loc, "项快捷键", "Shortcuts")
            ));
        }
        *self.rows.borrow_mut() = rows.to_vec();
        self.pills();
        self.draw();
    }

    fn select(self: &Rc<Self>, selection: Option<String>) {
        self.selected.replace(selection);
        self.limit.set(PAGE);
        self.pills();
        self.draw();
    }

    fn pills(self: &Rc<Self>) {
        let Some(flow) = self.pills.upgrade() else {
            return;
        };
        while let Some(child) = flow.first_child() {
            flow.remove(&child)
        }
        let mut labels = vec![None];
        for row in self.rows.borrow().iter() {
            let label = Some(localize_keybind_category(&row.category, self.loc));
            if !labels.contains(&label) {
                labels.push(label)
            }
        }
        if !labels.contains(&self.selected.borrow()) {
            self.selected.replace(None);
        }
        for label in labels {
            let title = label
                .as_deref()
                .unwrap_or_else(|| tr(self.loc, "全部分类", "All categories"));
            let button = make_pill_button(title, label == *self.selected.borrow());
            let model = self.clone();
            button.connect_clicked(move |_| model.select(label.clone()));
            flow.insert(&button, -1);
        }
        set_flow_children_unfocusable(&flow);
    }

    fn draw(self: &Rc<Self>) {
        let (Some(content), Some(search)) = (self.content.upgrade(), self.search.upgrade()) else {
            return;
        };
        clear_box_children(&content);
        let selected = self.selected.borrow().clone();
        let query = search.text().trim().to_lowercase();
        let rows = self.rows.borrow();
        let hits = rows
            .iter()
            .filter(|row| {
                let category = localize_keybind_category(&row.category, self.loc);
                selected.as_ref().is_none_or(|s| s == &category)
                    && (row.matches_filter(&query)
                        || localize_keybind_title(row, self.loc)
                            .to_lowercase()
                            .contains(&query)
                        || category.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        if let Some(count) = self.count.upgrade() {
            count.set_text(&format!(
                "{} / {} {}",
                hits.len(),
                rows.len(),
                tr(self.loc, "项快捷键", "Shortcuts")
            ));
        }
        if hits.is_empty() {
            let none = gtk4::Label::new(Some(tr(
                self.loc,
                "没有匹配的快捷键",
                "No matching shortcuts",
            )));
            none.add_css_class("nd-caption");
            content.append(&none);
            return;
        }
        let list = build_list();
        for row in hits.iter().take(self.limit.get()) {
            list.append(&self.row(row))
        }
        content.append(&list);
        if hits.len() > self.limit.get() {
            let more =
                make_pill_button(tr(self.loc, "显示更多快捷键", "Show more shortcuts"), false);
            let model = self.clone();
            more.connect_clicked(move |_| {
                model.limit.set(model.limit.get().saturating_add(PAGE));
                model.draw()
            });
            content.append(&more)
        }
    }

    fn row(&self, item: &NiriKeybind) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");
        row.set_hexpand(true);
        let chord = gtk4::Label::new(Some(&localize_keychord_badge(&item.chord, self.loc)));
        chord.add_css_class("nd-kbd");
        chord.add_css_class("nd-tabular");
        chord.add_css_class("nd-user-content");
        chord.set_valign(gtk4::Align::Center);
        configure_ellipsize(&chord, 21);
        row.append(&chord);

        let title = gtk4::Label::new(Some(&localize_keybind_title(item, self.loc)));
        title.add_css_class("nd-row-title");
        title.add_css_class("nd-user-content");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 46);
        row.append(&title);

        if item.allow_when_locked {
            let badge = gtk4::Label::new(Some(tr(self.loc, "锁屏可用", "While locked")));
            badge.add_css_class("nd-badge");
            badge.add_css_class("nd-badge-warn");
            badge.set_valign(gtk4::Align::Center);
            row.append(&badge);
        }
        let category = gtk4::Label::new(Some(&localize_keybind_category(&item.category, self.loc)));
        category.add_css_class("nd-badge");
        category.set_valign(gtk4::Align::Center);
        row.append(&category);
        let filename = item
            .source_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("binds.kdl");
        let source = gtk4::Label::new(Some(&format!("{filename} #{}", item.line)));
        source.add_css_class("nd-caption");
        source.add_css_class("nd-tabular");
        source.add_css_class("nd-user-content");
        configure_ellipsize(&source, 17);
        row.append(&source);
        row
    }
}
