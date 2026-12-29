//! Rebuild only the four existing tiles from immutable snapshots. System
//! activity and startup have distinct controls. A user socket, a user
//! service and a missing system unit are independent observations.

use super::{
    Change, Field, Issue, Kind, Phase, Rc, Reason, Report, State, app_icon_widget, copy,
    make_pill_button, tr,
};
use gtk4::prelude::*;

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_width_chars(1);
    label
}

impl State {
    pub(super) fn paint(self: &Rc<Self>, reports: &[Report]) {
        let Some(grid) = self.grid.upgrade() else {
            return;
        };
        while let Some(child) = grid.first_child() {
            grid.remove(&child)
        }
        if !reports.is_empty() {
            let mut prior = self.undo.borrow_mut();
            prior.retain(|change| reports.iter().any(|r| change.matches(r)));
            // A startup receipt survives Studio restarts. Its actual
            // fingerprint is revalidated before showing confirmation.
            if self.first.replace(false) {
                prior.extend(reports.iter().filter_map(Report::startup_undo));
            }
        }
        for (index, kind) in Kind::ALL.into_iter().enumerate() {
            let report = reports.iter().find(|item| item.kind() == kind);
            let tile = self.tile(kind, report);
            grid.attach(&tile, (index % 2) as i32, (index / 2) as i32, 1, 1);
        }
    }

    fn tile(self: &Rc<Self>, kind: Kind, report: Option<&Report>) -> gtk4::Box {
        let loc = self.loc;
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cell.add_css_class("nd-tile");
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon = match kind {
            Kind::Docker | Kind::Podman => "drive-multidisk-symbolic",
            Kind::Libvirt => "computer-symbolic",
            Kind::Waydroid => &self.waydroid_icon,
        };
        top.append(&app_icon_widget(Some(icon), "computer-symbolic", 20));
        let title = gtk4::Label::new(Some(copy::name(kind)));
        title.add_css_class("nd-row-title");
        title.add_css_class("nd-user-content");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        top.append(&title);
        let phase = report
            .and_then(|item| item.activity().ok())
            .map(|a| a.phase);
        let status = match phase {
            Some(phase) => copy::status(kind, phase, loc),
            None if self.runtime.read_only_mode => tr(loc, "只读预览", "Preview"),
            None if report.is_none() => tr(loc, "待检查", "Pending"),
            None => tr(loc, "未知", "Unknown"),
        };
        let badge = gtk4::Label::new(Some(status));
        badge.add_css_class("nd-badge");
        if phase == Some(Phase::Running) {
            badge.add_css_class("nd-badge-ok")
        }
        top.append(&badge);
        cell.append(&top);
        cell.append(&caption(copy::description(kind, loc)));
        let unit = caption(kind.unit());
        unit.add_css_class("nd-user-content");
        cell.append(&unit);
        if let Some(report) = report {
            self.status(&cell, report);
            self.actions(&cell, report);
        }
        cell
    }

    fn status(&self, cell: &gtk4::Box, report: &Report) {
        let loc = self.loc;
        if let Ok(activity) = report.activity()
            && activity.available()
        {
            cell.append(&caption(copy::startup(activity.startup, loc)));
        }
        let current_user = match report.user_activity() {
            Ok(value) => copy::status(report.kind(), value.phase, loc),
            Err(_) => tr(loc, "未知", "Unknown"),
        };
        cell.append(&caption(&format!(
            "{} · {current_user}",
            tr(loc, "用户服务", "User unit")
        )));
        match report.user_alternative() {
            Ok(true) => cell.append(&caption(tr(
                loc,
                "检测到用户服务、启动设置或本地接口。",
                "A user service, startup setting or local endpoint was found.",
            ))),
            Err(_) => cell.append(&caption(tr(
                loc,
                "无法完整核对用户服务与本地接口。",
                "User services and endpoints could not be fully verified.",
            ))),
            Ok(false) => {}
        }
        if report.alternate_system() {
            cell.append(&caption(tr(
                loc,
                "发现独立的虚拟机管理服务或远程接口。",
                "A separate virtualization manager or remote endpoint is configured.",
            )));
        }
        if report.socket_active() && report.kind() != Kind::Podman {
            cell.append(&caption(tr(
                loc,
                "系统接口正在监听，连接可能触发启动。",
                "A listening system socket can trigger activation.",
            )));
        }
    }

    fn button(self: &Rc<Self>, change: Change, undo: bool) -> gtk4::Button {
        let label = copy::action(change.field(), change.enable(), undo, self.loc);
        let button = make_pill_button(label, false);
        let state = self.clone();
        button.connect_clicked(move |_| state.review(change.clone(), undo));
        button
    }

    fn actions(self: &Rc<Self>, cell: &gtk4::Box, report: &Report) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let mut seen = None;
        for field in Field::ALL {
            match report.change(field) {
                Ok(change) => {
                    if field == Field::Runtime
                        && change.enable()
                        && matches!(report.kind(), Kind::Waydroid | Kind::Libvirt)
                    {
                        cell.append(&caption(copy::stop_limit(report.kind(), self.loc)));
                    }
                    row.append(&self.button(change, false))
                }
                Err(Issue::Restricted(Reason::Missing)) => {}
                Err(Issue::Restricted(Reason::UnknownWorkload)) => {
                    cell.append(&caption(copy::stop_limit(report.kind(), self.loc)));
                }
                Err(reason) if seen != Some(reason) => {
                    cell.append(&caption(copy::issue(reason, self.loc)));
                    seen = Some(reason);
                }
                Err(_) => {}
            }
        }
        if row.first_child().is_some() {
            cell.append(&row)
        }
        if let Some(change) = self
            .undo
            .borrow()
            .iter()
            .find(|old| old.kind() == report.kind())
        {
            let button = self.button(change.clone(), true);
            button.set_halign(gtk4::Align::Start);
            cell.append(&button);
        }
    }
}
