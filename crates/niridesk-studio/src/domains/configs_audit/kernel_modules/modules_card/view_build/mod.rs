//! The kernel-modules card combines a read-only loaded-driver list with
//! two independent boot-policy editors. The card owns one editor. All
//! child signals and async completions use weak references, and every
//! operation carries a generation so an obsolete preview cannot commit.

mod copy;
mod probe;
mod review;
mod rows;
mod widgets;
mod wiring;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod widget_tests;

use super::super::super::ConfigsAuditHooks;
use super::super::helpers::ModuleSortMode;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModulesSnapshot, ModulePolicy};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const POLICIES: [ModulePolicy; 2] = [ModulePolicy::Load, ModulePolicy::Blacklist];

struct Editor {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    hooks: ConfigsAuditHooks,
    loc: UiLocale,
    ui: widgets::ModulesCardWidgets,
    snapshot: RefCell<Option<Arc<KernelModulesSnapshot>>>,
    busy: Cell<bool>,
    epoch: Cell<u64>,
    sort: Cell<ModuleSortMode>,
}

impl Editor {
    fn begin(&self) -> u64 {
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.busy.set(true);
        self.set_enabled();
        epoch
    }

    fn finish(&self) {
        self.busy.set(false);
        self.set_enabled();
    }

    fn set_enabled(&self) {
        let idle = !self.busy.get() && !self.runtime.read_only_mode;
        self.ui.refresh_btn.set_sensitive(idle);
        self.ui.list_box.set_sensitive(!self.busy.get());
        let snapshot = self.snapshot.borrow();
        for policy in POLICIES {
            let panel = self.ui.panel(policy);
            let source = snapshot.as_deref();
            let available =
                idle && source.is_some_and(|s| s.entries(policy).is_ok() && !s.read_only(policy));
            panel.flow.set_sensitive(available);
            panel
                .undo_btn
                .set_sensitive(available && source.is_some_and(|s| s.can_undo(policy)));
            let add = available
                && source.is_some_and(|s| {
                    s.entries(policy.peer()).is_ok()
                        && (policy == ModulePolicy::Load || s.can_check_usage())
                });
            panel.entry.set_sensitive(add);
            panel.add_btn.set_sensitive(add);
        }
    }

    fn message(&self, message: &str, error: bool) {
        let label = &self.ui.kmod_status_lbl;
        if error {
            label.add_css_class("error");
        } else {
            label.remove_css_class("error");
        }
        label.set_text(message);
    }

    fn start(self: &Rc<Self>) {
        self.wire();
        self.set_enabled();
        if self.runtime.read_only_mode {
            let preview = tr(self.loc, "只读预览", "Read-only preview");
            self.ui.loaded_badge.set_text(preview);
            self.message(preview, false);
            self.empty_list(preview);
        } else {
            self.refresh(None);
        }
    }
}

pub(in crate::domains::configs_audit) fn build_kernel_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, ui) = widgets::build_card_widgets(runtime.read_only_mode, loc);
    let editor = Rc::new(Editor {
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
        ui,
        snapshot: RefCell::default(),
        busy: Cell::new(false),
        epoch: Cell::new(0),
        sort: Cell::new(ModuleSortMode::Name),
    });
    editor.start();
    // The root is intentionally absent from ModulesCardWidgets. Keeping a
    // strong reference to it in this closure would pin the entire domain.
    card.connect_destroy(move |_| {
        editor.epoch.set(editor.epoch.get().wrapping_add(1));
        *editor.snapshot.borrow_mut() = None;
    });
    card
}
