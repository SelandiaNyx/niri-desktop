//! Existing interface list and DNS controls. Inventory cannot pick a target,
//! even when only one interface has a gateway. Each refresh belongs to the
//! mapped card and is invalidated on navigation or a newer selection.

mod actions;
mod copy;
mod layout;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::dbus_services::nm_settings::dns::{
    DnsChange, DnsDevice, DnsIssue, DnsReview, DnsScope,
};
use niridesk_sys::{DnsPreset, probe_network_interfaces};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::super::super::NetSyncHooks;
use super::super::list_builders::rebuild_interface_list;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use layout::Controls;

pub(super) type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Listing,
    Reading,
    Prompt,
    Applying,
}

struct View {
    controls: Controls,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    devices: RefCell<Vec<DnsDevice>>,
    selected: RefCell<Option<DnsDevice>>,
    current: RefCell<Option<DnsReview>>,
    inverse: RefCell<Option<DnsChange>>,
    scope: Cell<DnsScope>,
    phase: Cell<Phase>,
    generation: Cell<u64>,
    iface_epoch: Cell<u64>,
    pending_refresh: Cell<bool>,
}

pub(super) fn build_interfaces_and_dns_section(
    body: &gtk4::Box,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &NetSyncHooks,
    loc: UiLocale,
) -> LocalVoidSlot {
    let view = Rc::new_cyclic(|weak| View {
        controls: Controls::build(body, loc, weak),
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        devices: RefCell::new(Vec::new()),
        selected: RefCell::new(None),
        current: RefCell::new(None),
        inverse: RefCell::new(None),
        scope: Cell::new(DnsScope::Live),
        phase: Cell::new(Phase::Ready),
        generation: Cell::new(0),
        iface_epoch: Cell::new(0),
        pending_refresh: Cell::new(false),
    });
    view.render();
    if rt.read_only_mode {
        view.controls.say(tr(
            loc,
            "只读预览，不查询连接或更改 DNS。",
            "Read-only preview. No connections are queried or changed.",
        ));
        return Rc::new(RefCell::new(None));
    }
    let refresh: Rc<dyn Fn()> = {
        let view = view.clone();
        Rc::new(move || view.refresh(None))
    };
    if let Some(container) = view.controls.container.upgrade() {
        let trigger = refresh.clone();
        container.connect_map(move |_| trigger());
        let hidden = view.clone();
        container.connect_unmap(move |_| {
            hidden
                .iface_epoch
                .set(hidden.iface_epoch.get().wrapping_add(1));
            if hidden.phase.get() != Phase::Applying {
                hidden.begin(Phase::Ready);
                hidden.current.replace(None);
                hidden.render();
            }
        });
    }
    *hooks.refresh_interfaces.borrow_mut() = Some(Rc::downgrade(&refresh));
    Rc::new(RefCell::new(Some(refresh)))
}

impl View {
    fn begin(&self, phase: Phase) -> u64 {
        self.phase.set(phase);
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }
    fn valid(&self, id: u64, phase: Phase) -> bool {
        self.generation.get() == id && self.phase.get() == phase
    }

    fn interfaces(self: &Rc<Self>) {
        let id = self.iface_epoch.get().wrapping_add(1);
        self.iface_epoch.set(id);
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, probe_network_interfaces(), move |ifaces| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.iface_epoch.get() == id && v.controls.mapped())
                else {
                    return;
                };
                if let Some(list) = view.controls.interfaces.upgrade() {
                    rebuild_interface_list(&list, &ifaces, &view.coord, view.loc);
                }
            });
    }

    fn refresh(self: &Rc<Self>, reason: Option<&'static str>) {
        if self.rt.read_only_mode || !self.controls.mapped() {
            return;
        }
        if self.phase.get() == Phase::Applying {
            self.pending_refresh.set(true);
            return;
        }
        self.pending_refresh.set(false);
        self.interfaces();
        self.current.replace(None);
        let id = self.begin(Phase::Listing);
        self.render();
        self.controls.say(
            reason.unwrap_or_else(|| tr(self.loc, "正在检查活跃设备…", "Checking active devices…")),
        );
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.rt, DnsDevice::list(), move |result| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.valid(id, Phase::Listing) && v.controls.mapped())
                else {
                    return;
                };
                let error = result.as_ref().err().map(|e| copy::issue(*e, view.loc));
                let devices = result.unwrap_or_default();
                // Never restore a selection by list index, device name or SSID.
                let index = view
                    .selected
                    .borrow()
                    .as_ref()
                    .and_then(|d| devices.iter().position(|v| d == v));
                let lost = view.selected.borrow().is_some() && index.is_none();
                view.controls.replace_targets(&devices, index, view.loc);
                view.devices.replace(devices);
                view.begin(Phase::Ready);
                if let Some(index) = index {
                    view.select(Some(index), reason);
                    return;
                }
                view.selected.replace(None);
                view.render();
                let idle = if lost {
                    copy::issue(DnsIssue::Changed, view.loc)
                } else if view.devices.borrow().is_empty() {
                    tr(
                        view.loc,
                        "没有可单独管理的活跃以太网或无线连接。",
                        "No eligible active Ethernet or Wi-Fi connection.",
                    )
                } else {
                    copy::choose(view.loc)
                };
                view.controls.say(reason.or(error).unwrap_or(idle));
            });
    }

    fn select(self: &Rc<Self>, index: Option<usize>, reason: Option<&'static str>) {
        if self.rt.read_only_mode || !self.controls.mapped() || self.phase.get() != Phase::Ready {
            return;
        }
        self.current.replace(None);
        let selected = index.and_then(|n| self.devices.borrow().get(n).cloned());
        self.selected.replace(selected.clone());
        let Some(target) = selected else {
            self.render();
            self.controls.say(copy::choose(self.loc));
            return;
        };
        let id = self.begin(Phase::Reading);
        self.render();
        self.controls.say(reason.unwrap_or_else(|| {
            tr(
                self.loc,
                "正在核对设备和两份 DNS 设置…",
                "Checking device and both DNS settings…",
            )
        }));
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.rt,async move {target.inspect().await},move|result|{
            let Some(view)=weak.upgrade().filter(|v|v.valid(id,Phase::Reading) && v.controls.mapped()) else {return;};
            view.begin(Phase::Ready);
            let message=match result {
                Ok(review)=>{
                    let stale = view.inverse.borrow().as_ref().is_some_and(|undo|
                        undo.before().device()==review.device() && !review.accepts(undo));
                    view.current.replace(Some(review));
                    if stale {
                        view.inverse.replace(None);
                        tr(view.loc,"设备、配置或访问条件已改变，先前的撤销已失效。",
                            "Device, settings or access changed. The previous undo is no longer valid.")
                    } else {""}
                }
                Err(issue)=>copy::issue(issue,view.loc),
            };
            view.render();
            view.controls.say(reason.unwrap_or(message));
        });
    }

    fn render(&self) {
        let ready = self.phase.get() == Phase::Ready && !self.rt.read_only_mode;
        let review = self.current.borrow();
        let scope = self.scope.get();
        self.controls
            .set_available(ready, !self.devices.borrow().is_empty(), review.is_some());
        self.controls.scopes.set_active(scope);
        self.controls.presets.clear_active();
        let mut selected = None;
        for preset in DnsPreset::ALL {
            let result = review.as_ref().map(|r| r.plan(scope, preset));
            if matches!(result, Some(Err(DnsIssue::Unchanged))) {
                selected = Some(preset);
            }
            self.controls.set_preset(preset, ready, result, self.loc);
        }
        if let Some(preset) = selected {
            self.controls.presets.set_active(preset);
        }
        let inverse = self.inverse.borrow();
        self.controls
            .details(review.as_ref(), scope, inverse.as_ref(), ready, self.loc);
    }
}
