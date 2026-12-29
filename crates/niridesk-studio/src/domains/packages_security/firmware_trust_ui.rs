//! Existing firmware and peripheral trust card. Opening it inspects only the
//! name registry and local peripheral records. A local daemon check and a
//! network metadata refresh have distinct, explicitly confirmed actions.
//! Preview mode performs no live reads or writes.

mod render;
#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, append_tile_to_grid, build_disclosure, build_list, build_section_card,
        build_tile_grid, confirm_action, make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    BusTrustDevice, FirmwareRefreshError as Issue, FwupdStatus, can_refresh_fwupd_metadata,
    inspect_fwupd_devices, probe_fwupd_status, read_active_fwupd_devices,
    refresh_fwupd_metadata_via_polkit, scan_bus_trust_devices,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Passive,
    Inspect,
    Metadata,
}

impl Request {
    fn confirmation(self, loc: UiLocale) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::Passive => None,
            Self::Inspect => Some((
                tr(loc, "查询固件更新？", "Check firmware updates?"),
                tr(
                    loc,
                    "可能启动本机固件服务并读取设备信息。只查询本机已有的固件目录，不安装固件。服务可能继续运行。",
                    "This may start the local firmware service and read device information. It checks the local catalog without installing firmware. The service may keep running.",
                ),
                tr(loc, "查询", "Check"),
            )),
            Self::Metadata => Some((
                tr(loc, "更新固件目录？", "Refresh firmware catalog?"),
                tr(
                    loc,
                    "将请求管理员授权，可能启动本机固件服务，并从已配置的远程来源联网下载固件目录、更新本机缓存。不会安装固件。",
                    "This requests administrator approval, may start the firmware service and downloads metadata from configured remotes into the local cache. It does not install firmware.",
                ),
                tr(loc, "更新目录", "Refresh catalog"),
            )),
        }
    }
}

fn notice(loc: UiLocale, result: Result<(), Issue>) -> &'static str {
    match result {
        Ok(()) => tr(loc, "固件目录已刷新。", "Firmware catalog refreshed."),
        Err(Issue::Canceled) => tr(loc, "已取消授权。", "Authorization canceled."),
        Err(Issue::Denied) => tr(
            loc,
            "未获授权或工具无法启动。",
            "Authorization failed or the helper could not start.",
        ),
        Err(Issue::Missing) => tr(
            loc,
            "缺少可信的固件更新工具。",
            "A trusted firmware tool is unavailable.",
        ),
        Err(Issue::Busy) => tr(
            loc,
            "正在刷新固件目录。",
            "A catalog refresh is already in progress.",
        ),
        Err(Issue::TimedOut) => tr(
            loc,
            "刷新超时，请重新查询当前状态。",
            "Refresh timed out. Check the current status again.",
        ),
        Err(Issue::Failed) => tr(
            loc,
            "固件目录刷新失败。",
            "Could not refresh the firmware catalog.",
        ),
    }
}

struct Snapshot {
    firmware: FwupdStatus,
    devices: Vec<BusTrustDevice>,
    can_refresh: bool,
    metadata: Option<Result<(), Issue>>,
}

async fn collect(request: Request) -> Snapshot {
    let metadata = if request == Request::Metadata {
        Some(
            tokio::task::spawn_blocking(refresh_fwupd_metadata_via_polkit)
                .await
                .unwrap_or(Err(Issue::Failed)),
        )
    } else {
        None
    };
    let (firmware, hardware) = tokio::join!(
        async {
            match request {
                Request::Inspect => inspect_fwupd_devices().await,
                Request::Metadata if metadata == Some(Ok(())) => read_active_fwupd_devices().await,
                _ => probe_fwupd_status().await,
            }
        },
        tokio::task::spawn_blocking(|| (scan_bus_trust_devices(), can_refresh_fwupd_metadata()))
    );
    let (devices, can_refresh) = hardware.unwrap_or_default();
    Snapshot {
        firmware,
        devices,
        can_refresh,
        metadata,
    }
}

#[derive(Default)]
struct Gate {
    ticket: Cell<u64>,
    busy: Cell<bool>,
}

impl Gate {
    fn begin(&self, observed: u64, read_only: bool) -> Option<u64> {
        if read_only || self.busy.get() || self.ticket.get() != observed {
            return None;
        }
        let ticket = observed.checked_add(1)?;
        self.ticket.set(ticket);
        self.busy.set(true);
        Some(ticket)
    }

    fn finish(&self, ticket: u64) -> bool {
        self.ticket.get() == ticket && self.busy.replace(false)
    }
}

struct Card {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    loc: UiLocale,
    gate: Gate,
    root: glib::WeakRef<gtk4::Box>,
    check: glib::WeakRef<gtk4::Button>,
    metadata: glib::WeakRef<gtk4::Button>,
    fw_value: glib::WeakRef<gtk4::Label>,
    bus_value: glib::WeakRef<gtk4::Label>,
    fw_list: glib::WeakRef<gtk4::Box>,
    bus_list: glib::WeakRef<gtk4::Box>,
}

impl Card {
    fn wire(self: &Rc<Self>, button: &gtk4::Button, request: Request) {
        let view = self.clone();
        button.connect_clicked(move |button| {
            if view.runtime.read_only_mode || !button.is_mapped() || !button.is_sensitive() {
                return;
            }
            let Some((title, text, ok)) = request.confirmation(view.loc) else {
                return;
            };
            let weak = Rc::downgrade(&view);
            let ticket = view.gate.ticket.get();
            confirm_action(Some(button), title, text, ok, move || {
                if let Some(view) = weak.upgrade() {
                    view.begin(request, ticket);
                }
            });
        });
    }

    fn begin(self: &Rc<Self>, request: Request, observed: u64) {
        if self.coord.generation() != self.generation
            || !self
                .root
                .upgrade()
                .is_some_and(|card| request == Request::Passive || card.is_mapped())
        {
            return;
        }
        let Some(ticket) = self.gate.begin(observed, self.runtime.read_only_mode) else {
            return;
        };
        for button in [&self.check, &self.metadata]
            .into_iter()
            .filter_map(glib::WeakRef::upgrade)
        {
            button.set_sensitive(false);
        }
        if let Some(label) = self.fw_value.upgrade() {
            label.set_text(if request == Request::Metadata {
                tr(self.loc, "正在刷新目录…", "Refreshing catalog…")
            } else {
                tr(self.loc, "正在检查…", "Checking…")
            });
        }
        let hold = (request != Request::Passive)
            .then(|| gtk4::gio::Application::default().map(|app| app.hold()));
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.runtime, collect(request), move |snapshot| {
                let _hold = hold;
                if let Some(view) = weak.upgrade()
                    && view.gate.finish(ticket)
                {
                    view.present(snapshot);
                }
            });
    }

    fn present(&self, snapshot: Snapshot) {
        if let Some(button) = self.check.upgrade() {
            button.set_sensitive(true);
        }
        if let Some(button) = self.metadata.upgrade() {
            button.set_sensitive(snapshot.can_refresh);
            button.set_visible(snapshot.can_refresh);
        }
        if let (Some(value), Some(list)) = (self.fw_value.upgrade(), self.fw_list.upgrade()) {
            render::firmware_list(&list, &value, snapshot.firmware, self.loc);
        }
        if let (Some(value), Some(list)) = (self.bus_value.upgrade(), self.bus_list.upgrade()) {
            render::peripherals(&list, &value, snapshot.devices, self.loc);
        }
        if let Some(result) = snapshot.metadata {
            self.coord.toast(notice(self.loc, result));
        }
    }
}

fn tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let title = gtk4::Label::new(Some(title));
    title.add_css_class("nd-caption");
    let value = gtk4::Label::new(Some(value));
    value.add_css_class("nd-row-title");
    for label in [&title, &value] {
        label.set_xalign(0.0);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        tile.append(label);
    }
    (tile, value)
}

pub(in crate::domains::packages_security) fn build_firmware_trust_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "固件健康与外设信任状态", "Firmware Health & Bus Trust"),
        Some(tr(
            loc,
            "查询本机固件目录与外设授权情况。联网更新目录需单独确认。",
            "Check local firmware and peripheral authorization. Network catalog refresh requires separate confirmation.",
        )),
    );
    let check = make_pill_button(tr(loc, "查询更新", "Check updates"), false);
    let metadata = make_pill_button(tr(loc, "更新目录", "Refresh catalog"), false);
    check.set_sensitive(false);
    metadata.set_sensitive(false);
    metadata.set_visible(false);
    actions.append(&check);
    actions.append(&metadata);
    let start = if runtime.read_only_mode {
        tr(loc, "只读预览", "Read-only preview")
    } else {
        tr(loc, "正在检查…", "Checking…")
    };
    let grid = build_tile_grid(2);
    let (firmware, fw_value) = tile(tr(loc, "固件状态", "Firmware status"), start);
    let (peripheral, bus_value) = tile(tr(loc, "外设授权", "Peripheral authorization"), start);
    append_tile_to_grid(&grid, &firmware, 150);
    append_tile_to_grid(&grid, &peripheral, 150);
    let fw_list = build_list();
    let bus_list = build_list();
    let disclosure = build_disclosure(
        tr(loc, "外设授权详情", "Peripheral authorization details"),
        None,
        false,
        &bus_list,
    );
    body.append(&grid);
    body.append(&fw_list);
    body.append(&disclosure);

    let view = Rc::new(Card {
        runtime: runtime.clone(),
        coord: coord.clone(),
        generation: coord.generation(),
        gate: Gate::default(),
        loc,
        root: card.downgrade(),
        check: check.downgrade(),
        metadata: metadata.downgrade(),
        fw_value: fw_value.downgrade(),
        bus_value: bus_value.downgrade(),
        fw_list: fw_list.downgrade(),
        bus_list: bus_list.downgrade(),
    });
    view.wire(&check, Request::Inspect);
    view.wire(&metadata, Request::Metadata);
    view.begin(Request::Passive, 0);
    card
}
