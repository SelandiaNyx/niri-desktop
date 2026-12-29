//! Keep the native list and badges. Runtime and boot policy each have a
//! distinct row. Missing, custom and unknown services never get a predicted
//! toggle. Portal activity is not evidence of a sharing session.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::StudioTab;
use niridesk_sys::net_control::{
    RemoteField::{self, *},
    RemoteIssue, RemotePanel,
    RemoteServiceKind::{self, *},
    RemoteStatus, RemoteValue,
};
use std::rc::Rc;

use super::{View, copy};
use crate::domains::storage_services::build_unit_inspector_button;
use crate::domains::{build_list_row, clear_box_children, make_pill_button, set_badge_state};

impl View {
    fn jump(&self, tab: StudioTab, card: &'static str, label: &str) -> gtk4::Button {
        let button = make_pill_button(label, false);
        let coord = self.coord.clone();
        button.connect_clicked(move |_| {
            coord.navigate_to(tab, card);
        });
        button
    }

    fn row(
        &self,
        rows: &gtk4::Box,
        icon: &str,
        title: &str,
        body: &str,
        field: RemoteField,
        value: RemoteValue,
    ) -> gtk4::Box {
        let row = build_list_row(Some(icon), title, Some(body), false);
        if let Some(subtitle) = row.subtitle {
            // Safety explanations should remain legible on narrow windows.
            subtitle.set_single_line_mode(false);
            subtitle.set_ellipsize(gtk4::pango::EllipsizeMode::None);
            subtitle.set_wrap(true);
            subtitle.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            subtitle.set_max_width_chars(44);
        }
        let badge = gtk4::Label::new(None);
        badge.set_valign(gtk4::Align::Center);
        let (kind, text) = copy::badge(field, value, self.loc);
        set_badge_state(&badge, kind, text);
        row.trailing.append(&badge);
        rows.append(&row.root);
        row.trailing
    }

    fn portal(&self, rows: &gtk4::Box, value: RemoteValue) {
        let loc = self.loc;
        let controls = self.row(
            rows,
            "video-display-symbolic",
            tr(loc, "桌面共享门户", "Desktop sharing portal"),
            copy::portal(loc),
            Running,
            value,
        );
        controls.append(&self.jump(
            StudioTab::AudioCapture,
            "capture-dynamic-cast",
            tr(loc, "屏幕共享", "Screen sharing"),
        ));
    }

    pub(super) fn render_preview(&self) {
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        for kind in RemoteServiceKind::ALL {
            for field in RemoteField::ALL {
                self.row(
                    &rows,
                    icon(kind, field),
                    copy::title(kind, field, self.loc),
                    tr(self.loc, "只读预览", "Read-only preview"),
                    field,
                    RemoteValue::Unknown,
                );
            }
        }
        self.portal(&rows, RemoteValue::Unknown);
    }

    fn service(self: &Rc<Self>, rows: &gtk4::Box, status: &RemoteStatus, agent: bool) -> bool {
        let loc = self.loc;
        let kind = status.kind();
        let mut lost = false;
        let mut history = self.live_undo.borrow_mut();
        let last = &mut history[Self::slot(kind)];
        if last
            .as_ref()
            .is_some_and(|inverse| !status.accepts(inverse))
        {
            lost = true;
            *last = None;
        }
        let runtime_undo = last.clone();
        drop(history);
        for field in RemoteField::ALL {
            let next = status.change(field);
            let value = status.value(field);
            let description = match next {
                Ok(_) => copy::description(kind, field, agent, loc),
                Err(issue) => copy::reason(issue, loc),
            };
            let controls = self.row(
                rows,
                icon(kind, field),
                copy::title(kind, field, loc),
                description,
                field,
                value,
            );
            if matches!(next, Err(RemoteIssue::Missing)) {
                let name = match kind {
                    Sshd => tr(loc, "查找 openssh", "Find openssh"),
                    Tailscaled => tr(loc, "查找 tailscale", "Find tailscale"),
                };
                controls.append(&self.jump(StudioTab::PackagesSecurity, "pkg-repo-search", name));
                break;
            }
            if field == Running {
                controls.append(&build_unit_inspector_button(
                    kind.unit_name(),
                    false,
                    &self.rt,
                    &self.coord,
                    tr(loc, "定义", "Unit"),
                    loc,
                ));
            }
            if let Ok(change) = next {
                let inverse = match field {
                    Running => runtime_undo.as_ref(),
                    Startup => status.startup_undo(),
                };
                // The inverse represents the same next direction. Do not
                // offer a second button that can bypass the undo receipt.
                let button =
                    self.change_button(inverse.unwrap_or(change).clone(), inverse.is_some());
                controls.append(&button);
            }
        }
        lost
    }

    pub(super) fn render(self: &Rc<Self>, state: &RemotePanel) -> bool {
        let Some(rows) = self.rows.upgrade() else {
            return false;
        };
        clear_box_children(&rows);
        let mut lost = false;
        for status in &state.services {
            lost |= self.service(&rows, status, state.agent_configured);
        }
        self.portal(&rows, state.portal);
        lost
    }
}

fn icon(kind: RemoteServiceKind, field: RemoteField) -> &'static str {
    match (kind, field) {
        (_, Startup) => "system-run-symbolic",
        (Sshd, Running) => "network-server-symbolic",
        (Tailscaled, Running) => "network-vpn-symbolic",
    }
}
