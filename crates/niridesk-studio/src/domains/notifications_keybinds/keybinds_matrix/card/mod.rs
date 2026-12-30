//! Mount and refresh the existing shortcuts card. The mapped editor owns a
//! private, revision-bound review. Preview windows never read personal data.
//! Control callbacks retain only weak handles to widgets and stale workers
//! cannot re-enable an old form, confirm a change, or replace a newer list.

mod copy;
mod form;
mod review;
#[cfg(test)]
mod tests;

use super::matrix_render::Matrix;
use crate::{
    domains::{
        DomainCoordinator, build_section_card, clear_box_children, make_pill_button, set_pointer,
    },
    runtime::{StudioInitialData, StudioRuntime},
};
use form::Form;
use gtk4::{glib, prelude::*};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomKeybindEntry as Item,
    niri::shortcuts::{Change, Issue, Review},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

enum Intent {
    Edit(Option<usize>, Option<Item>),
    Undo,
}

struct View {
    loc: UiLocale,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    ticket: Cell<u64>,
    busy: Cell<bool>,
    committing: Cell<bool>,
    status: glib::WeakRef<gtk4::Label>,
    panel: glib::WeakRef<gtk4::Box>,
    refresh: glib::WeakRef<gtk4::Button>,
    matrix: Rc<Matrix>,
    form: RefCell<Option<Rc<Form>>>,
    dialog: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .max_width_chars(55)
        .build();
    label.add_css_class("nd-caption");
    label
}

pub(in crate::domains::notifications_keybinds) fn build_keybinds_matrix_card(
    rt: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, header, body) = build_section_card(
        tr(loc, "全局快捷键", "Global shortcuts"),
        Some(tr(
            loc,
            "按键、标题和分类可以搜索。这里只保存配置，不会运行命令。",
            "Search by key, title or category. Saving updates the configuration without running a command.",
        )),
    );
    card.set_vexpand(true);
    body.set_vexpand(true);
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    header.append(&refresh);
    let status = caption("");
    body.append(&status);
    let expander = gtk4::Expander::builder()
        .label(tr(loc, "管理自定义快捷键", "Manage custom shortcuts"))
        .expanded(false)
        .hexpand(true)
        .build();
    expander.add_css_class("nd-disclosure");
    set_pointer(&expander);
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    panel.add_css_class("nd-inset");
    expander.set_child(Some(&panel));
    body.append(&expander);
    let matrix = Matrix::build(loc, &body, &header, hero, coord, &initial.keybinds);
    if rt.read_only_mode {
        refresh.set_sensitive(false);
        expander.set_sensitive(false);
        status.set_label(tr(
            loc,
            "只读预览，未读取个人快捷键。",
            "Read-only preview. Personal shortcuts stay private.",
        ));
        return card;
    }
    let view = Rc::new(View {
        loc,
        rt: rt.clone(),
        coord: coord.clone(),
        generation: coord.generation(),
        ticket: Cell::new(0),
        busy: Cell::new(false),
        committing: Cell::new(false),
        status: status.downgrade(),
        panel: panel.downgrade(),
        refresh: refresh.downgrade(),
        matrix,
        form: RefCell::new(None),
        dialog: RefCell::new(None),
    });
    let target = view.clone();
    refresh.connect_clicked(move |_| target.load());
    let target = view.clone();
    card.connect_map(move |_| {
        if target.draft() {
            target.sync_editing()
        } else {
            target.load()
        }
    });
    let target = view.clone();
    panel.connect_unmap(move |_| target.conceal());
    card.connect_unmap(move |_| {
        view.ticket.set(view.ticket.get().wrapping_add(1));
        if view.coord.generation() == view.generation {
            view.coord.shortcut_editing.set(false)
        }
        let modal = view.dialog.borrow_mut().take();
        if let Some(dialog) = modal.and_then(|weak| weak.upgrade()) {
            dialog.force_close()
        }
        if view.committing.get() || (!view.draft() && !view.busy.get()) {
            view.form.borrow_mut().take();
            if let Some(panel) = view.panel.upgrade() {
                clear_box_children(&panel)
            }
        }
    });
    card
}

impl View {
    fn message(&self, text: &str, error: bool) {
        if let Some(status) = self.status.upgrade() {
            status.set_label(text);
            if error {
                status.add_css_class("error")
            } else {
                status.remove_css_class("error")
            }
        }
    }

    fn problem(&self, issue: Issue) {
        self.message(copy::problem(self.loc, issue), true)
    }

    fn mapped(&self) -> bool {
        self.coord.generation() == self.generation
            && self.status.upgrade().is_some_and(|w| w.is_mapped())
    }

    fn sync_editing(&self) {
        if self.mapped() {
            self.coord
                .shortcut_editing
                .set(self.busy.get() || self.draft());
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        if !busy {
            self.committing.set(false);
        }
        if let Some(panel) = self.panel.upgrade() {
            panel.set_sensitive(!busy)
        }
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(!busy)
        }
        self.sync_editing()
    }

    fn begin(&self) -> Option<u64> {
        if self.rt.read_only_mode || !self.mapped() || self.busy.get() {
            return None;
        }
        self.conceal();
        let ticket = self.ticket.get().wrapping_add(1);
        self.ticket.set(ticket);
        self.set_busy(true);
        self.message(
            tr(self.loc, "正在核对快捷键…", "Checking shortcuts…"),
            false,
        );
        Some(ticket)
    }

    fn current(self: &Rc<Self>, ticket: u64) -> bool {
        if self.ticket.get() == ticket && self.mapped() {
            return true;
        }
        // Only one operation can be in flight. A remap during the previous
        // operation must re-read the graph before offering another write.
        self.set_busy(false);
        if self.draft() {
            self.message(
                tr(
                    self.loc,
                    "已停止核对，草稿仍保留。请重新审阅。",
                    "Review stopped. Your draft is still here. Review it again before saving.",
                ),
                false,
            );
        } else if self.mapped() {
            self.load()
        }
        false
    }

    fn publish(&self, rows: &[niridesk_sys::NiriKeybind]) {
        self.matrix.replace(rows);
        let notify = self.coord.shortcut_index_hook.borrow().clone();
        if let Some(notify) = notify {
            notify(rows)
        }
    }

    fn load(self: &Rc<Self>) {
        if self.draft() {
            self.message(copy::finish_first(self.loc), true);
            return;
        }
        let Some(ticket) = self.begin() else { return };
        let manager = self.rt.config_mgr.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    Review::load(&manager).map(Arc::new).map_err(|issue| {
                        // A hand-written or ambiguous source can still be searched.
                        // Parsing an unsafe graph returns no partial inventory.
                        let matrix = niridesk_sys::parse_niri_keybinds(
                            manager.niri_dir().join("config.kdl"),
                        )
                        .unwrap_or_default();
                        (issue, matrix)
                    })
                })
                .await
                .unwrap_or_else(|_| Err((Issue::Unavailable, Vec::new())))
            },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(data) => view.install(data, None),
                    Err((issue, rows)) => {
                        view.publish(&rows);
                        view.form.borrow_mut().take();
                        if let Some(panel) = view.panel.upgrade() {
                            clear_box_children(&panel);
                            panel.append(&caption(copy::problem(view.loc, issue)));
                        }
                        view.problem(issue);
                        view.set_busy(false);
                    }
                }
            },
        );
    }

    fn install(self: &Rc<Self>, data: Arc<Review>, saved: Option<bool>) {
        self.publish(data.matrix());
        if let Some(host) = self.panel.upgrade() {
            self.form.borrow_mut().take();
            clear_box_children(&host);
            let form = Form::mount(self, &host, data.clone());
            self.form.replace(Some(form));
        }
        self.set_busy(false);
        self.message(copy::status(self.loc, data.legacy(), saved), false);
    }

    fn prepare(self: &Rc<Self>, source: Arc<Review>, intent: Intent) {
        let Some(ticket) = self.begin() else { return };
        let manager = self.rt.config_mgr.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                match intent {
                    Intent::Edit(index, item) => source.prepare(&manager, index, item).await,
                    Intent::Undo => source.prepare_undo(&manager).await,
                }
            },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(change) => view.confirm(ticket, change, false),
                    Err(issue) => {
                        view.set_busy(false);
                        view.problem(issue)
                    }
                }
            },
        );
    }

    fn commit(self: &Rc<Self>, ticket: u64, change: Change) {
        // If unmapped while committing, discard this revision. The next
        // visit must read back the result rather than resubmit a stale draft.
        self.committing.set(true);
        let undo = change.undoing();
        let manager = self.rt.config_mgr.clone();
        let view = self.clone();
        self.message(
            tr(
                self.loc,
                "正在保存并核对文件…",
                "Saving and verifying the file…",
            ),
            false,
        );
        self.coord.spawn_scoped(
            &self.rt,
            async move { change.apply(&manager).await.map(Arc::new) },
            move |result| {
                if !view.current(ticket) {
                    return;
                }
                match result {
                    Ok(saved) => view.install(saved, Some(undo)),
                    Err(issue) => {
                        view.set_busy(false);
                        view.problem(issue)
                    }
                }
            },
        );
    }
}
