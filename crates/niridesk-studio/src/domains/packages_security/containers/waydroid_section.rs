//! Android launchers on the existing containers card. Use the same visible
//! XDG desktop entries as the software library. Never call a package listing
//! command, wake the guest or run an app when opening, refreshing or filtering.
//! Retain search state, bound the visible grid and discard obsolete callbacks.

mod grid;
mod icon;
mod launch;
pub(in crate::domains) use launch::wire_waydroid_launch;
#[cfg(test)]
mod tests;

use super::super::search_rows::Rendered;
use super::super::shared::AppControlShared;
use super::helpers::{RefreshHandler, RefreshRequest, format_waydroid_count_badge};
use crate::domains::app_controls::cpu_editor::waydroid;
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WaydroidMode as Mode, WaydroidSessionStatus, probe_waydroid_session_status, scan_desktop_apps,
    waydroid_cpu::Target,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

struct Pane {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    host: glib::WeakRef<gtk4::Box>,
    badge: glib::WeakRef<gtk4::Label>,
    count: glib::WeakRef<gtk4::Label>,
    note: glib::WeakRef<gtk4::Label>,
    cpu: glib::WeakRef<gtk4::Button>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    grid: glib::WeakRef<gtk4::FlowBox>,
    scroller: glib::WeakRef<gtk4::ScrolledWindow>,
    more: glib::WeakRef<gtk4::Button>,
    icons: Arc<tokio::sync::Semaphore>,
    catalog: RefCell<grid::Catalog>,
    status: RefCell<Option<WaydroidSessionStatus>>,
    request: Cell<u64>,
    revision: Cell<u64>,
    shown: Cell<usize>,
    rows: Rendered,
    launching: Cell<bool>,
}

pub(super) fn build_waydroid_section(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    host: &gtk4::Box,
    loc: UiLocale,
) -> RefreshHandler {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = gtk4::Label::new(Some(tr(
        loc,
        "Waydroid 桌面启动器",
        "Waydroid desktop launchers",
    )));
    title.add_css_class("nd-section-title");
    title.set_halign(gtk4::Align::Start);
    title.set_hexpand(true);
    header.append(&title);
    let badge = gtk4::Label::new(None);
    header.append(&badge);
    let count = gtk4::Label::new(None);
    count.add_css_class("nd-badge");
    count.add_css_class("nd-tabular");
    header.append(&count);
    // Re-indexing desktop files must never open an engine socket or perform
    // Podman storage discovery. It has an independent, read-only refresh.
    let reload = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    reload.set_tooltip_text(Some(tr(
        loc,
        "重新读取安卓桌面启动器和会话状态，不启动安卓会话。",
        "Refresh desktop launchers and session status without starting Android.",
    )));
    reload.set_sensitive(!rt.read_only_mode);
    header.append(&reload);
    host.append(&header);

    let note = gtk4::Label::new(None);
    note.add_css_class("nd-caption");
    note.set_wrap(true);
    note.set_xalign(0.0);
    host.append(&note);

    let cpu = waydroid::button(rt, loc, Target::Container, false);
    cpu.set_halign(gtk4::Align::Start);
    host.append(&cpu);

    let search = gtk4::SearchEntry::builder()
        .search_delay(120)
        .placeholder_text(tr(
            loc,
            "搜索应用名称或安卓包名…",
            "Search by app name or Android package…",
        ))
        .hexpand(true)
        .build();
    host.append(&search);
    let grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .valign(gtk4::Align::Start)
        .build();
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(120)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&grid)
        .build();
    host.append(&scroller);
    let more = make_pill_button(tr(loc, "显示更多启动器", "Show more launchers"), false);
    more.set_halign(gtk4::Align::Center);
    host.append(&more);

    let view = Rc::new(Pane {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        host: host.downgrade(),
        badge: badge.downgrade(),
        count: count.downgrade(),
        note: note.downgrade(),
        cpu: cpu.downgrade(),
        search: search.downgrade(),
        grid: grid.downgrade(),
        scroller: scroller.downgrade(),
        more: more.downgrade(),
        icons: Arc::new(tokio::sync::Semaphore::new(3)),
        catalog: RefCell::default(),
        status: RefCell::default(),
        request: Cell::new(0),
        revision: Cell::new(0),
        shown: Cell::new(0),
        rows: Rendered::default(),
        launching: Cell::new(false),
    });
    let refresh = Rc::downgrade(&view);
    let retire = Rc::downgrade(&view);
    // Disable the parent only. The grid itself remains disabled while an
    // already-confirmed launch is pending, even when filtering completes.
    view.rows.bind(
        &search,
        &scroller,
        Rc::new(move || {
            if let Some(view) = refresh.upgrade() {
                view.render_grid(true);
            }
        }),
        move || {
            if let Some(view) = retire.upgrade() {
                // A pending session review must not target a row that was
                // retired, even after changing back to the same search text.
                view.revision.set(view.revision.get().saturating_add(1));
                if let Some(more) = view.more.upgrade() {
                    more.set_sensitive(false);
                }
            }
        },
    );
    let weak = Rc::downgrade(&view);
    more.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.render_grid(false);
        }
    });

    let weak = Rc::downgrade(&view);
    reload.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.refresh(RefreshRequest::Manual);
        }
    });

    // A package refresh can replace the shared catalog while this page is
    // hidden. A weak subscription updates only this view, never starts another
    // discovery and never registers a second app with an invented identity.
    let weak = Rc::downgrade(&view);
    let update: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(view) = weak.upgrade() {
            *view.catalog.borrow_mut() =
                grid::Catalog::project(&view.rt.applications.apps.borrow(), loc);
            view.render();
        }
    });
    shared.library.catalog_changed.observe(&update);
    update();
    let lease = RefCell::new(Some(update));
    host.connect_destroy(move |_| {
        lease.borrow_mut().take();
    });
    Rc::new(move |request| view.refresh(request))
}

impl Pane {
    fn refresh(self: &Rc<Self>, request: RefreshRequest) {
        if self.rt.read_only_mode || self.host.upgrade().is_none() {
            return;
        }
        let Some(ticket) = self.request.get().checked_add(1) else {
            return;
        };
        self.request.set(ticket);
        self.status.borrow_mut().take();
        self.render();
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, probe_waydroid_session_status(), move |status| {
                let Some(view) = weak.upgrade().filter(|v| v.request.get() == ticket) else {
                    return;
                };
                *view.status.borrow_mut() = Some(status);
                view.render();
            });
        if request != RefreshRequest::Manual {
            return;
        }
        // An explicit refresh sees new .desktop exports and updates the
        // existing library. Its own generation rejects superseded scans.
        let library = self.rt.applications.clone();
        let scan = library.start_scan();
        let feedback = self.coord.feedback();
        let loc = self.loc;
        self.coord.spawn_scoped(
            &self.rt,
            async {
                tokio::task::spawn_blocking(|| {
                    let apps = scan_desktop_apps();
                    let index = DesktopAppIndex::from_apps(&apps);
                    (apps, index)
                })
                .await
            },
            move |result| match result {
                Ok((apps, index)) => {
                    library.publish(scan, apps, index);
                }
                Err(_) => feedback.toast(tr(
                    loc,
                    "未能更新桌面启动器。",
                    "Could not refresh desktop launchers.",
                )),
            },
        );
    }

    fn render(self: &Rc<Self>) {
        let (Some(host), Some(badge), Some(count), Some(note), Some(cpu)) = (
            self.host.upgrade(),
            self.badge.upgrade(),
            self.count.upgrade(),
            self.note.upgrade(),
            self.cpu.upgrade(),
        ) else {
            return;
        };
        let size = self.catalog.borrow().len();
        let mode = self
            .status
            .borrow()
            .as_ref()
            .map(WaydroidSessionStatus::mode);
        host.set_visible(size > 0 || !matches!(mode, None | Some(Mode::Missing)));
        let (kind, title, message) = status_copy(mode, self.rt.read_only_mode, self.loc);
        set_badge_state(&badge, kind, title);
        count.set_text(&format_waydroid_count_badge(size, self.loc));
        note.set_text(message);
        cpu.set_visible(mode == Some(Mode::Running) && !self.rt.read_only_mode);
        self.render_grid(true);
    }
}

fn status_copy(
    mode: Option<Mode>,
    preview: bool,
    loc: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if preview {
        return (
            BadgeKind::Neutral,
            tr(loc, "只读预览", "Preview"),
            tr(
                loc,
                "只显示桌面启动器，未查询安卓会话。",
                "Desktop launchers only. The Android session was not queried.",
            ),
        );
    }
    match mode {
        None => (
            BadgeKind::Neutral,
            tr(loc, "查询中…", "Checking…"),
            tr(
                loc,
                "正在核实当前用户的安卓会话。",
                "Checking the Android session for this account.",
            ),
        ),
        Some(Mode::Missing) => (
            BadgeKind::Neutral,
            tr(loc, "未安装", "Not installed"),
            tr(
                loc,
                "已保留桌面启动器，但未找到系统安装的 Waydroid。",
                "Saved launchers are visible. A system installation of Waydroid was not found.",
            ),
        ),
        Some(Mode::ServiceStopped) => (
            BadgeKind::Neutral,
            tr(loc, "服务未运行", "Service inactive"),
            tr(
                loc,
                "本机服务未运行，桌面启动器仅供查看。",
                "The local service is inactive. Launchers are view only.",
            ),
        ),
        Some(Mode::Unavailable) => (
            BadgeKind::Warn,
            tr(loc, "无法核实", "Unverified"),
            tr(
                loc,
                "无法核实本机会话或启动工具，已暂停操作。",
                "Could not verify the local session or launcher. Actions are disabled.",
            ),
        ),
        Some(Mode::OtherSession) => (
            BadgeKind::Warn,
            tr(loc, "其他会话", "Different session"),
            tr(
                loc,
                "安卓正在其他用户或桌面会话中运行，此处仅供查看。",
                "Android is active in another account or desktop session. View only.",
            ),
        ),
        Some(Mode::Idle) => (
            BadgeKind::Neutral,
            tr(loc, "会话未启动", "Session inactive"),
            tr(
                loc,
                "仅列出软件库中的桌面启动器，确认启动应用后才会开启安卓会话。",
                "These launchers come from the software library. Starting an app can open an Android session after confirmation.",
            ),
        ),
        Some(Mode::Frozen) => (
            BadgeKind::Neutral,
            tr(loc, "已冻结", "Frozen"),
            tr(
                loc,
                "浏览启动器不会唤醒安卓，确认启动应用后会解冻会话。",
                "Browsing keeps Android frozen. Confirming an app launch will wake the session.",
            ),
        ),
        Some(Mode::Running) => (
            BadgeKind::Ok,
            tr(loc, "会话运行中", "Session running"),
            tr(
                loc,
                "仅显示软件库中可见的安卓桌面启动器，应用可能已卸载。",
                "Only Android desktop launchers visible in the library are listed. Some may outlive their apps.",
            ),
        ),
    }
}
