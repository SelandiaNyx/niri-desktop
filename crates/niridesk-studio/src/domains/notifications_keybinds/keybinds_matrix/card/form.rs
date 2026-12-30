//! A draft belongs to exactly one reviewed source and optionally one row.
//! Editing is explicit. Chord aliases only detect collisions. Never infer
//! an overwrite by matching the entered chord against the list.

use super::{Intent, Issue, Item, Review, View, caption, copy};
use crate::domains::{configure_ellipsize, make_pill_button, set_pointer};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::{cell::Cell, rc::Rc, sync::Arc};

pub(super) struct Form {
    source: Arc<Review>,
    slot: Cell<Option<usize>>,
    hint_generation: Cell<u64>,
    filling: Cell<bool>,
    chord: glib::WeakRef<gtk4::Entry>,
    command: glib::WeakRef<gtk4::PasswordEntry>,
    title: glib::WeakRef<gtk4::Entry>,
    locked: glib::WeakRef<gtk4::Switch>,
    save: glib::WeakRef<gtk4::Button>,
    reset: glib::WeakRef<gtk4::Button>,
    hint: glib::WeakRef<gtk4::Label>,
}

fn field(placeholder: &str, max: i32) -> gtk4::Entry {
    // Reserve one extra scalar. Silently truncating to an accepted limit
    // could turn a rejected paste into a different but valid key or title.
    let entry = gtk4::Entry::builder()
        .placeholder_text(placeholder)
        .max_length(max + 1)
        .hexpand(true)
        .width_chars(8)
        .build();
    entry.add_css_class("nd-user-content");
    entry.update_property(&[gtk4::accessible::Property::Label(placeholder)]);
    entry
}

fn conceal(command: &gtk4::PasswordEntry) {
    // Leave the peek icon attached. Reset the delegate on every selection,
    // collapse and unmap so a previous reveal cannot disclose another row.
    if let Some(text) = command
        .delegate()
        .and_then(|d| d.downcast::<gtk4::Text>().ok())
    {
        text.set_visibility(false);
    }
}

impl Form {
    pub(super) fn mount(view: &Rc<View>, host: &gtk4::Box, source: Arc<Review>) -> Rc<Self> {
        let l = view.loc;
        let fields = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let chord = field(
            tr(l, "按键组合，如 Mod+Shift+T", "Shortcut, e.g. Mod+Shift+T"),
            128,
        );
        let title = field(tr(l, "可选标题", "Optional title"), 256);
        fields.append(&chord);
        fields.append(&title);
        host.append(&fields);

        let command = gtk4::PasswordEntry::builder()
            .placeholder_text(tr(l, "程序和参数", "Program and arguments"))
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        command.set_enable_undo(false);
        command.add_css_class("nd-user-content");
        command.update_property(&[gtk4::accessible::Property::Label(tr(
            l,
            "程序和参数",
            "Program and arguments",
        ))]);
        host.append(&command);

        let locked = gtk4::Switch::builder()
            .active(false)
            .valign(gtk4::Align::Center)
            .build();
        let label = caption(tr(l, "锁屏时也允许执行", "Allow while locked"));
        locked.update_relation(&[gtk4::accessible::Relation::LabelledBy(
            &[label.upcast_ref()],
        )]);
        set_pointer(&locked);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.append(&locked);
        label.set_hexpand(true);
        row.append(&label);
        let reset = make_pill_button(tr(l, "取消编辑", "Cancel edit"), false);
        reset.set_visible(false);
        row.append(&reset);
        let save = make_pill_button(save_label(l, false), true);
        row.append(&save);
        host.append(&row);
        let hint = caption("");
        hint.set_visible(false);
        hint.add_css_class("error");
        host.append(&hint);
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let explanation = caption(tr(
            l,
            "可修改由此处创建的条目。手写内容保持原样。",
            "Only entries created here can be edited. Handwritten settings stay intact.",
        ));
        explanation.set_hexpand(true);
        footer.append(&explanation);
        let undo = make_pill_button(tr(l, "撤销上次保存", "Undo last save"), false);
        undo.set_sensitive(source.can_undo());
        footer.append(&undo);
        host.append(&footer);

        let form = Rc::new(Self {
            source,
            slot: Cell::new(None),
            hint_generation: Cell::new(0),
            filling: Cell::new(false),
            chord: chord.downgrade(),
            command: command.downgrade(),
            title: title.downgrade(),
            locked: locked.downgrade(),
            save: save.downgrade(),
            reset: reset.downgrade(),
            hint: hint.downgrade(),
        });
        form.rows(view, host);
        // Each closure has a weak reference to this exact form. A detached
        // button can never select the same numerical slot in a newer review.
        let handle = || (Rc::downgrade(&form), view.clone());
        let (target, owner) = handle();
        save.connect_clicked(move |_| {
            if let Some(form) = target.upgrade() {
                form.submit(&owner)
            }
        });
        let (target, owner) = handle();
        undo.connect_clicked(move |_| {
            if let Some(form) = target.upgrade()
                && form.can_switch(&owner)
            {
                owner.prepare(form.source.clone(), Intent::Undo);
            }
        });
        let (target, owner) = handle();
        reset.connect_clicked(move |_| {
            if let Some(form) = target.upgrade() {
                form.select(&owner, None)
            }
        });
        let (target, owner) = handle();
        chord.connect_changed(move |_| {
            if let Some(form) = target.upgrade() {
                form.changed(&owner);
                form.check(&owner)
            }
        });
        let (target, owner) = handle();
        command.connect_changed(move |_| {
            if let Some(form) = target.upgrade() {
                form.changed(&owner)
            }
        });
        let (target, owner) = handle();
        title.connect_changed(move |_| {
            if let Some(form) = target.upgrade() {
                form.changed(&owner)
            }
        });
        let (target, owner) = handle();
        locked.connect_active_notify(move |_| {
            if let Some(form) = target.upgrade() {
                form.changed(&owner)
            }
        });
        for field in [chord, title] {
            let weak = save.downgrade();
            field.connect_activate(move |_| {
                if let Some(button) = weak.upgrade().filter(|b| b.is_sensitive()) {
                    button.emit_clicked()
                }
            });
        }
        let weak = save.downgrade();
        command.connect_activate(move |_| {
            if let Some(button) = weak.upgrade().filter(|b| b.is_sensitive()) {
                button.emit_clicked()
            }
        });
        form
    }

    fn rows(self: &Rc<Self>, view: &Rc<View>, host: &gtk4::Box) {
        let l = view.loc;
        for (index, item) in self.source.rows().enumerate() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("nd-row");
            row.add_css_class("compact");
            let key = gtk4::Label::new(Some(&item.chord));
            key.add_css_class("nd-kbd");
            key.add_css_class("nd-user-content");
            configure_ellipsize(&key, 18);
            row.append(&key);
            let label = if item.title.is_empty() {
                tr(l, "自定义命令", "Custom command")
            } else {
                &item.title
            };
            let title = gtk4::Label::new(Some(label));
            title.set_hexpand(true);
            title.set_xalign(0.);
            title.add_css_class("nd-user-content");
            configure_ellipsize(&title, 28);
            row.append(&title);
            if item.allow_when_locked {
                let badge = gtk4::Label::new(Some(tr(l, "锁屏可用", "While locked")));
                badge.add_css_class("nd-badge");
                badge.add_css_class("nd-badge-warn");
                row.append(&badge);
            }
            let edit = make_pill_button(tr(l, "编辑", "Edit"), false);
            let target = Rc::downgrade(self);
            let owner = view.clone();
            edit.connect_clicked(move |_| {
                if let Some(form) = target.upgrade()
                    && form.can_switch(&owner)
                {
                    form.select(&owner, Some(index))
                }
            });
            row.append(&edit);
            let delete = make_pill_button(tr(l, "删除", "Remove"), false);
            let target = Rc::downgrade(self);
            let owner = view.clone();
            delete.connect_clicked(move |_| {
                if let Some(form) = target.upgrade()
                    && form.can_switch(&owner)
                {
                    owner.prepare(form.source.clone(), Intent::Edit(Some(index), None))
                }
            });
            row.append(&delete);
            host.append(&row);
        }
    }

    fn can_switch(&self, view: &View) -> bool {
        if self.dirty() {
            view.message(copy::finish_first(view.loc), true);
            return false;
        }
        view.mapped() && !view.busy.get()
    }

    fn dirty(&self) -> bool {
        self.slot.get().is_some()
            || self.chord.upgrade().is_some_and(|c| !c.text().is_empty())
            || self.command.upgrade().is_some_and(|c| !c.text().is_empty())
            || self.title.upgrade().is_some_and(|t| !t.text().is_empty())
            || self.locked.upgrade().is_some_and(|s| s.is_active())
    }

    fn changed(&self, view: &View) {
        if self.filling.get() {
            return;
        }
        if let Some(reset) = self.reset.upgrade() {
            reset.set_visible(self.dirty())
        }
        view.sync_editing();
    }

    fn select(self: &Rc<Self>, view: &Rc<View>, index: Option<usize>) {
        if view.busy.get() || !view.mapped() {
            return;
        }
        let (Some(chord), Some(title), Some(command), Some(locked), Some(save)) = (
            self.chord.upgrade(),
            self.title.upgrade(),
            self.command.upgrade(),
            self.locked.upgrade(),
            self.save.upgrade(),
        ) else {
            return;
        };
        let row = index.and_then(|i| self.source.rows().nth(i));
        if index.is_some() && row.is_none() {
            view.problem(Issue::Changed);
            return;
        }
        self.filling.set(true);
        self.slot.set(index);
        conceal(&command);
        chord.set_text(row.map_or("", |r| &r.chord));
        title.set_text(row.map_or("", |r| &r.title));
        command.set_text(&row.map(Item::command_for_editor).unwrap_or_default());
        locked.set_active(row.is_some_and(|r| r.allow_when_locked));
        save.set_label(save_label(view.loc, row.is_some()));
        self.filling.set(false);
        self.changed(view);
        self.check(view);
        view.message(copy::status(view.loc, self.source.legacy(), None), false);
        chord.grab_focus();
    }

    fn submit(self: &Rc<Self>, view: &Rc<View>) {
        if view.busy.get() || !view.mapped() {
            return;
        }
        let (Some(chord), Some(title), Some(command), Some(locked)) = (
            self.chord.upgrade(),
            self.title.upgrade(),
            self.command.upgrade(),
            self.locked.upgrade(),
        ) else {
            return;
        };
        conceal(&command);
        let item = Item::new(
            &chord.text(),
            &command.text(),
            &title.text(),
            locked.is_active(),
        );
        match item {
            Ok(item) => view.prepare(
                self.source.clone(),
                Intent::Edit(self.slot.get(), Some(item)),
            ),
            Err(issue) => view.problem(issue),
        }
    }

    fn check(self: &Rc<Self>, view: &Rc<View>) {
        if self.filling.get() {
            return;
        }
        let ticket = self.hint_generation.get().wrapping_add(1);
        self.hint_generation.set(ticket);
        let Some(hint) = self.hint.upgrade() else {
            return;
        };
        hint.set_visible(false);
        let Some(name) = self
            .chord
            .upgrade()
            .map(|field| field.text().to_string())
            .filter(|name| !name.is_empty())
        else {
            return;
        };
        let target = Rc::downgrade(self);
        let source = self.source.clone();
        let owner = view.clone();
        let index = self.slot.get();
        view.coord.spawn_scoped(
            &view.rt,
            async move {
                tokio::task::spawn_blocking(move || source.check_chord(index, &name))
                    .await
                    .unwrap_or(Err(Issue::Unavailable))
            },
            move |result| {
                if let Some(form) = target.upgrade()
                    && form.hint_generation.get() == ticket
                    && owner.mapped()
                    && let Some(hint) = form.hint.upgrade()
                    && let Err(problem) = result
                {
                    hint.set_label(copy::problem(owner.loc, problem));
                    hint.set_visible(true);
                }
            },
        );
    }
}

fn save_label(loc: UiLocale, editing: bool) -> &'static str {
    if editing {
        tr(loc, "审阅修改", "Review edit")
    } else {
        tr(loc, "审阅新增", "Review addition")
    }
}

impl View {
    pub(super) fn draft(&self) -> bool {
        self.form.borrow().as_ref().is_some_and(|form| form.dirty())
    }
    pub(super) fn conceal(&self) {
        if let Some(command) = self
            .form
            .borrow()
            .as_ref()
            .and_then(|form| form.command.upgrade())
        {
            conceal(&command)
        }
    }
}
