//! Bind each tray action to its rendered item, rail host and original coordinates.
//! This GTK-thread slot owns only the current request. Backend queries never own widgets,
//! and retiring one tray item must not close a running application's dock popover.

use std::cell::RefCell;
use std::sync::Arc;

use niridesk_ipc::UiLocale;
use niridesk_sys::TrayMenuNode;

use super::SpatialRailSurface;
use super::popover_host::retire_existing_popover;
use crate::state::{ShellModel, TrayDestination, TrayMenuRequest};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Fetching,
    Presented,
    Dispatched,
}

#[derive(Default)]
pub(super) struct TrayRequests(RefCell<Option<(Arc<TrayMenuRequest>, Phase)>>);

impl TrayRequests {
    fn install(&self, request: &Arc<TrayMenuRequest>, phase: Phase) {
        if let Some((old, _)) = self.0.replace(Some((request.clone(), phase))) {
            old.cancel();
        }
    }

    fn take(&self, request: &Arc<TrayMenuRequest>, phase: Phase) -> bool {
        self.0
            .borrow_mut()
            .take_if(|(active, state)| *state == phase && Arc::ptr_eq(active, request))
            .is_some()
    }

    fn cancel(&self) {
        if let Some((request, _)) = self.0.take() {
            request.cancel();
        }
    }
}

impl Drop for TrayRequests {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl SpatialRailSurface {
    pub(super) fn cancel_tray_request(&self) {
        self.tray_requests.cancel();
    }

    pub(crate) fn invalidate_tray_anchor(&self) {
        if let Some((request, phase)) = self.tray_requests.0.take() {
            self.retire_tray_request(&request, phase);
        }
    }

    /// Run before a coalesced redraw. Removing and re-adding an address in the same frame
    /// must not make the old request valid again. Cosmetic updates keep the menu alive.
    pub(crate) fn reconcile_tray_request(&self, model: &ShellModel) {
        let stale = self
            .tray_requests
            .0
            .borrow_mut()
            .take_if(|(request, _)| !request.matches(model, self.is_stage_suspended()));
        if let Some((request, phase)) = stale {
            self.retire_tray_request(&request, phase);
        }
    }

    fn retire_tray_request(&self, request: &TrayMenuRequest, phase: Phase) {
        request.cancel();
        if phase != Phase::Presented {
            return;
        }
        if request.stage {
            self.tray.lose_standalone_anchor();
        } else {
            let ours = self
                .active_popover
                .borrow()
                .as_ref()
                .is_some_and(|(popover, _)| {
                    self.tray.owns_popover(&request.target.address, popover)
                });
            if ours {
                retire_existing_popover(&self.active_popover);
            }
        }
    }

    fn live_anchor(&self, request: &TrayMenuRequest, model: &ShellModel) -> bool {
        request.matches(model, self.is_stage_suspended())
            && (request.stage || self.tray.mapped_anchor(&request.target.address))
    }

    pub(crate) fn begin_tray_request(
        &self,
        model: &ShellModel,
        address: &str,
        path: Option<String>,
        xy: (i32, i32),
    ) -> Option<Arc<TrayMenuRequest>> {
        let target = TrayDestination::lookup(model, address)?;
        let request = TrayMenuRequest::new(target, path, xy, self.is_stage_suspended());
        if !self.live_anchor(&request, model) {
            return None;
        }
        self.retire_active_popover();
        let phase = if request.menu_path.is_some() {
            Phase::Fetching
        } else {
            Phase::Dispatched
        };
        self.tray_requests.install(&request, phase);
        Some(request)
    }

    /// Temporarily detach a valid reply *before* retiring siblings. Their normal dismissal
    /// cancels queued tray work. Never clear a newer slot when a stale result arrives.
    pub(crate) fn accept_tray_reply(
        &self,
        model: &ShellModel,
        request: &Arc<TrayMenuRequest>,
    ) -> bool {
        if !self.tray_requests.take(request, Phase::Fetching) {
            return false;
        }
        if !self.live_anchor(request, model)
            || self.active_popover.borrow().is_some()
            || self.cast_menu.is_open()
        {
            request.cancel();
            return false;
        }
        true
    }

    pub(crate) fn authorize_tray_fallback(&self, request: &Arc<TrayMenuRequest>) {
        self.tray_requests.install(request, Phase::Dispatched);
    }

    pub(crate) fn accept_tray_click(
        &self,
        model: &ShellModel,
        request: &Arc<TrayMenuRequest>,
    ) -> bool {
        if !self.tray_requests.take(request, Phase::Presented) {
            return false;
        }
        if !self.live_anchor(request, model) {
            request.cancel();
            return false;
        }
        self.tray_requests.install(request, Phase::Dispatched);
        true
    }

    pub(crate) fn present_tray_menu(
        &self,
        request: &Arc<TrayMenuRequest>,
        root: &TrayMenuNode,
        locale: UiLocale,
    ) {
        self.tray_requests.install(request, Phase::Presented);
        if request.stage {
            self.tray.present_standalone_menu(
                request,
                root,
                locale,
                self.layout.current_edge.get(),
            );
        } else {
            self.tray.present_menu(
                request,
                root,
                locale,
                self.host.tray_popover_window(),
                &self.active_popover,
            );
        }
    }
}
