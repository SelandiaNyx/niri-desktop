//! Persistent names are selected one row at a time. A failed read never
//! populates an editable empty list. Only a validated immutable worker
//! result reaches confirmation. Deleting a custom row is never implicit.

use super::{View, caption, copy, entry};
use crate::domains::{
    build_list, build_list_row, clear_box_children, make_pill_button,
    sanitize::sanitize_single_line, widgets_kit::build_compact_dropdown,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NamedWorkspaceSpec as Item, SystemOpsError,
    workspaces_config::{Change, Review},
};
use std::{cell::Cell, rc::Rc, sync::Arc};

enum Intent {
    Write(Option<usize>, Option<Item>),
    Undo,
}

struct Form {
    slot: Cell<Option<usize>>,
    name: gtk4::Entry,
    output: gtk4::DropDown,
    choices: Vec<String>,
    submit: gtk4::Button,
    reset: gtk4::Button,
}

impl Form {
    fn new(l: UiLocale, outputs: &[String], data: &Review) -> Self {
        let mut choices = outputs.to_vec();
        // Keep a disconnected output in the list. Editing only a name
        // must not silently change the saved connector to Automatic.
        for row in data.rows() {
            if let Some(name) = &row.item().open_on_output
                && row.editable()
                && !choices.contains(name)
            {
                choices.push(name.clone());
            }
        }
        let auto = tr(l, "自动分配", "Automatic");
        let labels = std::iter::once(auto.to_owned())
            .chain(choices.iter().map(|s| sanitize_single_line(s, 48)))
            .collect::<Vec<_>>();
        let output = build_compact_dropdown(&labels, 20);
        output.add_css_class("nd-user-content");
        output.update_property(&[gtk4::accessible::Property::Label(tr(
            l,
            "默认显示器",
            "Preferred display",
        ))]);
        let name = entry(tr(l, "工作区名称", "Workspace name"));
        let submit = make_pill_button(tr(l, "添加", "Add"), true);
        let reset = make_pill_button(tr(l, "取消编辑", "Cancel edit"), false);
        reset.set_visible(false);
        Self {
            slot: Cell::new(None),
            name,
            output,
            choices,
            submit,
            reset,
        }
    }

    fn select(&self, l: UiLocale, row: Option<(usize, &Item)>) {
        self.slot.set(row.map(|(index, _)| index));
        self.name.set_text(row.map_or("", |(_, item)| &item.name));
        let selected = row
            .and_then(|(_, item)| item.open_on_output.as_deref())
            .and_then(|name| self.choices.iter().position(|s| s == name))
            .map_or(0, |index| index as u32 + 1);
        self.output.set_selected(selected);
        self.submit.set_label(if row.is_some() {
            tr(l, "保存", "Save")
        } else {
            tr(l, "添加", "Add")
        });
        self.reset.set_visible(row.is_some());
        self.name.grab_focus();
    }

    fn has_draft(&self) -> bool {
        self.slot.get().is_some() || !self.name.text().is_empty() || self.output.selected() != 0
    }

    fn can_switch(&self, view: &View) -> bool {
        if !self.has_draft() {
            return true;
        }
        view.message(
            tr(
                view.loc,
                "请先保存或取消正在编辑的名称。",
                "Save or cancel the current name edit first.",
            ),
            true,
        );
        false
    }

    fn mount(self: &Rc<Self>, view: &Rc<View>, data: Arc<Review>, host: &gtk4::Box) {
        let input = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        input.append(&self.name);
        input.append(&self.output);
        input.append(&self.submit);
        host.append(&input);
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        actions.append(&self.reset);
        let l = view.loc;
        let undo = make_pill_button(tr(l, "撤销上次保存", "Undo last save"), false);
        undo.set_sensitive(data.can_undo());
        let previous = data.clone();
        let controller = view.clone();
        // The adjacent action owns the form. Its fields only reference
        // the form weakly and never own this button or its parent.
        let editing = self.clone();
        undo.connect_clicked(move |_| {
            if editing.can_switch(&controller) {
                controller.prepare(previous.clone(), Intent::Undo);
            }
        });
        actions.append(&undo);
        host.append(&actions);
        // Buttons belong to the same form. A weak edge back to it avoids
        // keeping an entire stale configuration and its widget tree alive.
        let weak = Rc::downgrade(self);
        self.name.connect_changed(move |_| {
            if let Some(form) = weak.upgrade() {
                form.reset.set_visible(form.has_draft());
            }
        });
        let weak = Rc::downgrade(self);
        self.output.connect_selected_notify(move |_| {
            if let Some(form) = weak.upgrade() {
                form.reset.set_visible(form.has_draft());
            }
        });
        let weak = Rc::downgrade(self);
        self.reset.connect_clicked(move |_| {
            if let Some(form) = weak.upgrade() {
                form.select(l, None)
            }
        });
        let weak = Rc::downgrade(self);
        let controller = view.clone();
        self.submit.connect_clicked(move |_| {
            let Some(form) = weak.upgrade() else {
                return;
            };
            let output = match form.output.selected() {
                0 => None,
                n => {
                    let Some(name) = form.choices.get(n as usize - 1) else {
                        return;
                    };
                    Some(name.clone())
                }
            };
            let item = Item {
                name: form.name.text().to_string(),
                open_on_output: output,
            };
            controller.prepare(data.clone(), Intent::Write(form.slot.get(), Some(item)));
        });
    }
}

impl View {
    pub(super) fn show_persistent(self: &Rc<Self>, result: Result<Arc<Review>, SystemOpsError>) {
        let Some(host) = self.disk.upgrade() else {
            return;
        };
        clear_box_children(&host);
        let l = self.loc;
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                host.append(&caption(copy::config_error(l, &error)));
                return;
            }
        };
        let list = build_list();
        let form = data
            .editable()
            .then(|| Rc::new(Form::new(l, &self.outputs, &data)));
        if data.rows().is_empty() {
            host.append(&caption(tr(
                l,
                "尚未设置固定工作区。",
                "No saved workspaces yet.",
            )));
        } else {
            host.append(&list);
        }
        for (index, record) in data.rows().iter().enumerate() {
            let item = record.item();
            let subtitle = item
                .open_on_output
                .as_deref()
                .map(|name| sanitize_single_line(name, 64))
                .unwrap_or_else(|| tr(l, "自动分配显示器", "Automatic display").into());
            let row = build_list_row(
                None,
                &sanitize_single_line(&item.name, 64),
                Some(&subtitle),
                false,
            );
            row.title.add_css_class("nd-user-content");
            if let Some(label) = &row.subtitle {
                label.add_css_class("nd-user-content");
            }
            if let Some(form) = form.as_ref().filter(|_| record.editable()) {
                let edit = make_pill_button(tr(l, "编辑", "Edit"), false);
                let remove = make_pill_button(tr(l, "移除", "Remove"), false);
                let editor = Rc::downgrade(form);
                let controller = self.clone();
                let item = item.clone();
                edit.connect_clicked(move |_| {
                    if let Some(form) = editor.upgrade()
                        && form.can_switch(&controller)
                    {
                        form.select(l, Some((index, &item)));
                    }
                });
                let source = data.clone();
                let editor = Rc::downgrade(form);
                let view = self.clone();
                remove.connect_clicked(move |_| {
                    if let Some(form) = editor.upgrade()
                        && form.can_switch(&view)
                    {
                        view.prepare(source.clone(), Intent::Write(Some(index), None))
                    }
                });
                row.trailing.append(&edit);
                row.trailing.append(&remove);
            } else {
                row.trailing.append(&caption(tr(l, "只读", "Read-only")));
            }
            list.append(&row.root);
        }
        if let Some(form) = form {
            form.mount(self, data, &host);
        } else {
            host.append(&caption(tr(
                l,
                "当前配置没有可安全编辑的工作区文件。可在配置编辑器中核对原文。",
                "No active workspace file can be edited safely. Review the source in the configuration editor.",
            )));
        }
    }

    fn editor_free(&self) -> bool {
        if self.coord.editor_dirty.get() {
            self.set_busy(false);
            self.message(
                tr(
                    self.loc,
                    "请先处理配置编辑器中尚未保存的更改。",
                    "Finish the unsaved changes in the configuration editor first.",
                ),
                true,
            );
            return false;
        }
        true
    }

    fn prepare(self: &Rc<Self>, source: Arc<Review>, intent: Intent) {
        let Some(ticket) = self.begin() else {
            return;
        };
        if !self.editor_free() {
            return;
        }
        let manager = self.rt.config_mgr.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                match intent {
                    Intent::Undo => source.prepare_undo(&manager).await,
                    Intent::Write(index, item) => source.prepare(&manager, index, item).await,
                }
            },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(action) => {
                        let dialog = copy::saved(view.loc, &action);
                        view.confirm(ticket, dialog, move |view| view.commit(ticket, action));
                    }
                    Err(error) => {
                        view.set_busy(false);
                        view.message(copy::config_error(view.loc, &error), true);
                    }
                }
            },
        );
    }

    fn commit(self: &Rc<Self>, ticket: u64, change: Change) {
        if !self.editor_free() {
            return;
        }
        let l = self.loc;
        let manager = self.rt.config_mgr.clone();
        let client = self.rt.niri.clone();
        let view = self.clone();
        self.message(
            tr(l, "正在保存并核对文件…", "Saving and verifying the file…"),
            false,
        );
        self.coord.spawn_scoped(
            &self.rt,
            async move { change.apply(&manager, client.as_ref()).await },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                view.set_busy(false);
                match result {
                    Ok((review, observed)) => {
                        view.show_persistent(Ok(Arc::new(review)));
                        let summary = if observed {
                            tr(
                                l,
                                "文件已保存，已收到桌面重载通知。",
                                "Saved. The desktop reported a reload.",
                            )
                        } else {
                            tr(
                                l,
                                "文件已保存，未确认桌面是否已重载。下次登录时请核对。",
                                "Saved. Reload was not confirmed. Check again next time you sign in.",
                            )
                        };
                        view.message(summary, false);
                    }
                    Err(error) => {
                        view.message(copy::config_error(l, &error), true);
                        if let Some(host) = view.disk.upgrade() {
                            clear_box_children(&host);
                            host.append(&caption(tr(
                                l,
                                "请刷新后重新核对文件。",
                                "Refresh to check the file again.",
                            )));
                        }
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests;
