//! Portable settings UI for the registered card. Weak handles own no widget.
//! All selection, cancellation, review and publish callbacks use the same
//! generation. Unmapping closes outstanding requests and forgets filenames.

use super::copy_and_sanitize as copy;
use crate::{
    domains::{
        DomainCoordinator, build_section_card, clear_box_children,
        configs_audit::ConfigsAuditHooks, make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PortableBundleAction as Action;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub(super) struct Gate {
    revision: Cell<u64>,
    token: RefCell<Option<Arc<AtomicBool>>>,
    pub busy: Cell<bool>,
}
impl Gate {
    pub fn invalidate(&self) {
        self.revision.set(self.revision.get().saturating_add(1));
        if let Some(old) = self.token.take() {
            old.store(true, Ordering::Release);
        }
        self.busy.set(false);
    }
    pub fn start(&self) -> u64 {
        self.invalidate();
        self.token.replace(Some(Arc::new(AtomicBool::new(false))));
        self.revision.get()
    }
    pub fn token(&self, ticket: u64) -> Option<Arc<AtomicBool>> {
        if ticket != self.revision.get() {
            return None;
        }
        self.token.borrow().clone()
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        self.invalidate();
    }
}

pub(super) struct View {
    pub rt: StudioRuntime,
    pub coord: DomainCoordinator,
    pub hooks: ConfigsAuditHooks,
    pub loc: UiLocale,
    pub gate: Gate,
    pub rows: glib::WeakRef<gtk4::Box>,
    pub panel: glib::WeakRef<gtk4::Box>,
    pub status: glib::WeakRef<gtk4::Label>,
    pub summary: glib::WeakRef<gtk4::Label>,
    pub buttons: [glib::WeakRef<gtk4::Button>; 3],
    pub refresh: glib::WeakRef<gtk4::Button>,
    pub selection: RefCell<Option<(Action, PathBuf)>>,
}

pub(super) fn label(text: &str) -> gtk4::Label {
    let item = gtk4::Label::new(Some(text));
    item.set_xalign(0.);
    item.set_wrap(true);
    item.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
    item.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    item.set_hexpand(true);
    item.add_css_class("nd-caption");
    item
}
pub(super) fn ensure_bundle_export_extension(dest_path: PathBuf) -> PathBuf {
    let lower = dest_path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return dest_path;
    }
    let mut raw = dest_path.into_os_string();
    raw.push(".tar.gz");
    PathBuf::from(raw)
}

impl View {
    pub fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }
    pub fn busy(&self, value: bool) {
        self.gate.busy.set(value);
        for (index, button) in self.buttons.iter().enumerate() {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(!value && (index != 0 || !self.rt.read_only_mode));
            }
        }
        if let Some(panel) = self.panel.upgrade() {
            panel.set_sensitive(!value);
        }
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(!value);
            refresh.set_visible(self.selection.borrow().is_some());
        }
    }
    pub fn window(&self) -> Option<gtk4::Window> {
        self.status
            .upgrade()
            .filter(|l| l.is_mapped())?
            .root()?
            .downcast()
            .ok()
    }
    pub fn clear(&self, forget: bool) {
        if forget {
            self.selection.take();
        }
        if let Some(rows) = self.rows.upgrade() {
            clear_box_children(&rows);
        }
        if let Some(panel) = self.panel.upgrade() {
            panel.set_visible(false);
        }
    }

    fn choose(self: &Rc<Self>, action: Action) {
        if self.gate.busy.get() || (action == Action::Export && self.rt.read_only_mode) {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let l = self.loc;
        let ticket = self.gate.start();
        self.clear(true);
        self.busy(true);
        if action == Action::Undo {
            self.inspect(ticket, action, PathBuf::new());
            return;
        }
        let exporting = action == Action::Export;
        let title = if exporting {
            tr(l, "选择迁移包的新文件名", "Choose a new bundle filename")
        } else {
            tr(l, "选择本地迁移包", "Choose a local bundle")
        };
        let dialog = gtk4::FileDialog::builder().title(title).modal(true).build();
        let view = self.clone();
        let ready = move |result: Result<gtk4::gio::File, glib::Error>| {
            if view.gate.token(ticket).is_none() {
                return;
            }
            let Ok(file) = result else {
                view.busy(false);
                view.message(tr(l, "已关闭文件选择。", "File selection closed."), false);
                return;
            };
            let Some(path) = file.path() else {
                view.busy(false);
                view.message(tr(l, "请选择本地文件。", "Choose a local file."), true);
                return;
            };
            let path = if exporting {
                ensure_bundle_export_extension(path)
            } else {
                path
            };
            view.inspect(ticket, action, path);
        };
        if exporting {
            // A suggested basename needs no XDG or filesystem query on GTK.
            dialog.set_initial_name(Some("niridesk-portable.tar.gz"));
            dialog.save(Some(&window), gtk4::gio::Cancellable::NONE, ready);
        } else {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(l, "迁移包", "Portable bundles")));
            for ext in ["tar.gz", "tgz"] {
                filter.add_suffix(ext);
            }
            let list = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            list.append(&filter);
            dialog.set_filters(Some(&list));
            dialog.open(Some(&window), gtk4::gio::Cancellable::NONE, ready);
        }
    }
}

pub(super) fn controls(body: &gtk4::Box, l: UiLocale) -> [gtk4::Button; 3] {
    let row = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(4)
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    let buttons = [
        make_pill_button(tr(l, "预览导出", "Review export"), true),
        make_pill_button(tr(l, "选择迁移包", "Open bundle"), false),
        make_pill_button(tr(l, "查看可撤销项", "Review undo"), false),
    ];
    for btn in &buttons {
        row.insert(btn, -1);
    }
    body.append(&row);
    buttons
}

pub(in crate::domains::configs_audit) fn build_portable_bundle_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "跨机迁移设置", "Portable settings"),
        Some(tr(
            loc,
            "将偏好、桌面设置和终端配色带到另一台电脑。导入和撤销时，逐项查看并确认更改。",
            "Move preferences, desktop settings and terminal colors to another computer. Review and confirm each import or undo.",
        )),
    );
    let badge = gtk4::Label::new(Some(tr(loc, "跨机可用", "Portable")));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    actions.append(&badge);
    let buttons = controls(&body, loc);
    let status = label(copy::excluded(loc));
    body.append(&status);
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    panel.add_css_class("nd-inset");
    panel.set_visible(false);
    let summary = label("");
    panel.append(&summary);
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(100)
        .max_content_height(248)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&rows)
        .build();
    panel.append(&scroll);
    body.append(&panel);
    let refresh = make_pill_button(tr(loc, "重新核对", "Review again"), false);
    refresh.set_halign(gtk4::Align::Start);
    body.append(&refresh);
    let view = Rc::new(View {
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
        gate: Gate::default(),
        panel: panel.downgrade(),
        summary: summary.downgrade(),
        rows: rows.downgrade(),
        status: status.downgrade(),
        buttons: buttons.each_ref().map(|b| b.downgrade()),
        refresh: refresh.downgrade(),
        selection: RefCell::new(None),
    });
    view.busy(false);
    for (btn, action) in buttons
        .into_iter()
        .zip([Action::Export, Action::Import, Action::Undo])
    {
        let view = view.clone();
        btn.connect_clicked(move |_| view.choose(action));
    }
    let retry = view.clone();
    refresh.connect_clicked(move |_| {
        if retry.gate.busy.get() {
            return;
        }
        let Some((action, path)) = retry.selection.borrow().clone() else {
            return;
        };
        let ticket = retry.gate.start();
        retry.clear(false);
        retry.busy(true);
        retry.inspect(ticket, action, path);
    });
    card.connect_unmap(move |_| {
        view.gate.invalidate();
        view.clear(true);
        view.busy(false);
        view.message(copy::excluded(loc), false);
    });
    card
}
