//! One named-workspace card with two independent scopes. Persistent changes
//! use the editor's reviewed catalog document. Session renames are bound to a
//! single compositor and stable workspace ID. Nothing is written on load.
//! Only weak widget handles survive across worker and modal callbacks.

mod copy;
mod persistent;
mod session;

use crate::{
    domains::{DomainCoordinator, build_group_label, build_section_card, make_pill_button},
    runtime::{StudioInitialData, StudioRuntime},
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, niri::workspace_session::Session, workspaces_config::Review};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

struct View {
    loc: UiLocale,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    ticket: Cell<u64>,
    busy: Cell<bool>,
    outputs: Vec<String>,
    live: RefCell<Option<Session>>,
    dialog: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    disk: glib::WeakRef<gtk4::Box>,
    transient: glib::WeakRef<gtk4::Box>,
    refresh: glib::WeakRef<gtk4::Button>,
    status: glib::WeakRef<gtk4::Label>,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(52)
        .width_chars(1)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn entry(placeholder: &str) -> gtk4::Entry {
    let field = gtk4::Entry::builder()
        .placeholder_text(placeholder)
        .max_length(256)
        .hexpand(true)
        .build();
    field.set_width_chars(5);
    field.add_css_class("nd-user-content");
    field.update_property(&[gtk4::accessible::Property::Label(placeholder)]);
    field
}

pub(super) fn build_named_workspaces_card(
    rt: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    build(
        rt,
        initial
            .niri_outputs
            .iter()
            .map(|output| output.name.clone())
            .collect(),
        coord,
        loc,
    )
}

fn build(
    rt: &StudioRuntime,
    outputs: Vec<String>,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, header, body) = build_section_card(
        tr(loc, "命名工作区管理", "Named Workspaces"),
        Some(tr(
            loc,
            "固定工作区会随配置载入。临时名称只影响当前桌面。",
            "Saved workspaces load with your settings. Temporary names apply only to this session.",
        )),
    );
    let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    header.append(&refresh);
    let status = caption("");
    body.append(&status);
    body.append(&build_group_label(tr(
        loc,
        "固定工作区",
        "Saved workspaces",
    )));
    let disk = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&disk);
    body.append(&build_group_label(tr(loc, "当前会话", "Current session")));
    let transient = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&transient);
    let view = Rc::new(View {
        loc,
        rt: rt.clone(),
        coord: coord.clone(),
        generation: coord.generation(),
        ticket: Cell::new(0),
        busy: Cell::new(false),
        outputs,
        live: RefCell::new(None),
        dialog: RefCell::new(None),
        disk: disk.downgrade(),
        transient: transient.downgrade(),
        refresh: refresh.downgrade(),
        status: status.downgrade(),
    });
    if rt.read_only_mode {
        refresh.set_sensitive(false);
        for host in [&disk, &transient] {
            host.append(&caption(tr(
                loc,
                "只读预览，未访问个人配置或桌面会话。",
                "Read-only preview. Personal files and sessions stay private.",
            )));
        }
        return card;
    }
    let action = view.clone();
    refresh.connect_clicked(move |_| action.load());
    let action = view.clone();
    status.connect_map(move |_| action.load());
    status.connect_unmap(move |_| {
        view.ticket.set(view.ticket.get().wrapping_add(1));
        let active = view.dialog.borrow_mut().take();
        if let Some(dialog) = active.and_then(|weak| weak.upgrade()) {
            dialog.force_close();
        }
    });
    card
}

impl View {
    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            label.set_label(text);
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
        }
    }

    fn mapped(&self) -> bool {
        self.coord.generation() == self.generation
            && self.status.upgrade().is_some_and(|label| label.is_mapped())
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        for weak in [&self.disk, &self.transient] {
            if let Some(container) = weak.upgrade() {
                container.set_sensitive(!busy);
            }
        }
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(!busy);
        }
    }

    fn begin(&self) -> Option<u64> {
        if !self.mapped() || self.rt.read_only_mode || self.busy.get() {
            return None;
        }
        let ticket = self.ticket.get().wrapping_add(1);
        self.ticket.set(ticket);
        self.set_busy(true);
        self.message(
            tr(self.loc, "正在核对工作区…", "Checking workspaces…"),
            false,
        );
        Some(ticket)
    }

    fn current(self: &Rc<Self>, ticket: u64) -> bool {
        if ticket == self.ticket.get() && self.mapped() {
            return true;
        }
        // On remap a single in-flight worker may still be finishing. Never
        // accept its cached result as the new baseline for the visible card.
        self.set_busy(false);
        if self.mapped() {
            self.load();
        }
        false
    }

    fn load(self: &Rc<Self>) {
        let Some(ticket) = self.begin() else {
            return;
        };
        let manager = self.rt.config_mgr.clone();
        let previous = self.live.borrow().clone();
        let client = self.rt.niri.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let disk =
                    tokio::task::spawn_blocking(move || Review::load(&manager).map(Arc::new));
                let live = async {
                    if let Some(previous) = previous
                        && let Ok(fresh) = previous.refresh().await
                    {
                        return Some(fresh);
                    }
                    Session::load(client.as_ref()?).await.ok()
                };
                let (disk, live) = tokio::join!(disk, live);
                let result = disk
                    .unwrap_or_else(|_| Err(SystemOpsError::Io(std::io::ErrorKind::Other.into())));
                (result, live)
            },
            move |(disk, live)| {
                if !view.current(ticket) {
                    return;
                }
                view.set_busy(false);
                view.message("", false);
                view.show_persistent(disk);
                view.show_session(live, None);
            },
        );
    }

    fn confirm(
        self: &Rc<Self>,
        ticket: u64,
        dialog: libadwaita::AlertDialog,
        apply: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        let Some(window) = self
            .status
            .upgrade()
            .and_then(|w| w.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.set_busy(false);
            return;
        };
        self.dialog.replace(Some(dialog.downgrade()));
        let view = self.clone();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |choice| {
            view.dialog.borrow_mut().take();
            if !view.current(ticket) {
                return;
            }
            if choice != "apply" || view.rt.read_only_mode {
                view.set_busy(false);
                view.message(
                    tr(
                        view.loc,
                        "已取消，未做更改。",
                        "Cancelled. No changes made.",
                    ),
                    false,
                );
                return;
            }
            apply(&view);
        });
    }
}
