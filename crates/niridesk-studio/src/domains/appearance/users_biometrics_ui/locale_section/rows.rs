//! Search installed choices without accepting a typed arbitrary value.
//! Keep a neutral first item, so opening or filtering the list never
//! constitutes consent. A selection change revokes an open confirmation.

use super::{Field, Panel, Review, copy, label, tr};
use crate::domains::{make_pill_button, widgets_kit::build_compact_dropdown};
use gtk4::prelude::*;
use std::rc::Rc;

impl Panel {
    pub(super) fn populate(self: &Rc<Self>, review: &Review) {
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        for field in Field::ALL
            .into_iter()
            .filter(|f| f.target() == self.primary.target())
        {
            let current = review.current(field);
            let title = label(copy::title(self.loc, field));
            let value = label(copy::value(self.loc, current));
            value.add_css_class("nd-user-content");
            let heading = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            heading.append(&title);
            heading.append(&value);
            rows.append(&heading);
            let options = match review.choices(field) {
                Ok(items) => items,
                Err(issue) => {
                    rows.append(&label(copy::reason(self.loc, issue)));
                    continue;
                }
            };
            let mut labels = vec![tr(self.loc, "选择要更改的值", "Choose a new value").to_owned()];
            if current.is_some() {
                labels.push(copy::default_choice(self.loc).to_owned());
            }
            labels.extend(
                options
                    .iter()
                    .filter(|s| !field.is_choice(current, s))
                    .cloned(),
            );
            let menu = build_compact_dropdown(&labels, 24);
            menu.set_hexpand(true);
            menu.add_css_class("nd-user-content");
            menu.set_expression(Some(gtk4::PropertyExpression::new(
                gtk4::StringObject::static_type(),
                gtk4::Expression::NONE,
                "string",
            )));
            menu.set_enable_search(true);
            menu.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
            menu.update_relation(&[gtk4::accessible::Relation::LabelledBy(
                &[title.upcast_ref()],
            )]);
            menu.set_selected(0);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let button = make_pill_button(tr(self.loc, "预览", "Review"), false);
            button.set_sensitive(false);
            let weak = button.downgrade();
            let panel = self.clone();
            menu.connect_selected_notify(move |dd| {
                panel.invalidate();
                if let Some(button) = weak.upgrade() {
                    button.set_sensitive(!matches!(dd.selected(), 0 | gtk4::INVALID_LIST_POSITION));
                }
            });
            let menu_weak = menu.downgrade();
            let panel = self.clone();
            let file = review.clone();
            let configured = current.is_some();
            button.connect_clicked(move |anchor| {
                let Some(menu) = menu_weak.upgrade() else {
                    return;
                };
                let index = menu.selected() as usize;
                if index == 0 || index >= labels.len() {
                    return;
                }
                let next = if configured && index == 1 {
                    None
                } else {
                    Some(labels[index].as_str())
                };
                match file.change(field, next) {
                    Ok(change) => panel.confirm(anchor, change),
                    Err(issue) => panel.message(copy::reason(panel.loc, issue)),
                }
            });
            row.append(&menu);
            row.append(&button);
            if let Some(change) = review.undo().filter(|change| change.field() == field) {
                let undo = make_pill_button(tr(self.loc, "撤销", "Undo"), false);
                let panel = self.clone();
                undo.connect_clicked(move |button| panel.confirm(button, change.clone()));
                row.append(&undo);
            }
            rows.append(&row);
        }
    }
}
