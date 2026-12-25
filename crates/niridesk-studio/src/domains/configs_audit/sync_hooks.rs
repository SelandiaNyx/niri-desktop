//! Cross-card synchronization hooks, Polkit error classification, and shared UI/badge helpers
//! for Studio Domain 10 (`StudioTab::ConfigsAudit`).
//!
//! - **What this file owns**:
//!   - Hook slot aliases ([`TunablesSyncHook`], [`VoidSyncHook`], [`BoolTriggerSlot`]) and
//!     [`ConfigsAuditHooks`] for weakly coupled cross-sub-tab refreshes with deterministic
//!     [`ConfigsAuditHooks::clear_hooks`] teardown.
//!   - [`PolkitOpError`] and [`classify_polkit_error`] so permission cancellations remain distinct
//!     from command/I/O failures.
//!   - Shared helpers [`set_flow_children_unfocusable`] and [`format_hero_audit_badge`].
//! - **Does NOT own**: Sub-tab metadata or card assembly (`subtabs.rs`), individual card widgets
//!   (`kernel_modules/`, `config_editor/`, `pacnew_audit/`, `backup_reset/`), or `niridesk-sys`.
//! - **Fault-isolation & safety boundaries**:
//!   - Hook triggers clone the callback out of `try_borrow()` before invoking it so callbacks can
//!     safely trigger sibling hooks or clear slots without re-entrant `RefCell` panics.
//!   - `hero_badge` remains `gtk4::Label` to match `pacnew_audit/health_card.rs` verbatim;
//!     [`ConfigsAuditHooks::clear_hooks`] releases all 4 closure slots on `connect_destroy`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelTunablesSnapshot, SystemOpsError};

pub(in crate::domains) type TunablesSyncHook =
    Rc<RefCell<Option<Rc<dyn Fn(&KernelTunablesSnapshot)>>>>;
pub(in crate::domains) type VoidSyncHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(in crate::domains) type BoolTriggerSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;

/// Preserves error diagnostics for Polkit-elevated operations instead of collapsing non-permission
/// failures into a bare boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::domains) enum PolkitOpError {
    CancelledOrDenied(String),
    Failed(String),
}

pub(in crate::domains) fn classify_polkit_error(err: SystemOpsError) -> PolkitOpError {
    match err {
        SystemOpsError::PermissionDenied(msg) => PolkitOpError::CancelledOrDenied(msg),
        other => PolkitOpError::Failed(other.to_string()),
    }
}

/// Prevent double Tab stops on `gtk4::FlowBox` wrappers containing interactive child widgets.
pub(in crate::domains) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

/// Shared Hero badge formatter so initial render and rerun audits keep the exact same format.
pub(in crate::domains) fn format_hero_audit_badge(
    ok_count: usize,
    total: usize,
    loc: UiLocale,
) -> String {
    if loc.is_zh() {
        format!("体检通过 {ok_count}/{total}")
    } else {
        format!("Audit OK {ok_count}/{total}")
    }
}

fn clone_hook<T: Clone>(slot: &Rc<RefCell<Option<T>>>) -> Option<T> {
    slot.try_borrow().ok().and_then(|guard| guard.clone())
}

fn clear_hook<T>(slot: &Rc<RefCell<Option<T>>>) {
    if let Ok(mut guard) = slot.try_borrow_mut() {
        *guard = None;
    }
}

/// Weakly coupled cross-card sync handles shared across the 4 sub-tabs of Domain 10.
#[derive(Clone)]
pub(in crate::domains) struct ConfigsAuditHooks {
    pub hero_badge: gtk4::Label,
    pub sync_tunables: TunablesSyncHook,
    pub reload_active_editor: VoidSyncHook,
    pub refresh_editor_catalog: VoidSyncHook,
    pub refresh_backup_archive: VoidSyncHook,
}

impl ConfigsAuditHooks {
    /// Construct a fresh hook bundle bound to the domain header status badge.
    pub(super) fn new(hero_badge: gtk4::Label) -> Self {
        Self {
            hero_badge,
            sync_tunables: Rc::new(RefCell::new(None)),
            reload_active_editor: Rc::new(RefCell::new(None)),
            refresh_editor_catalog: Rc::new(RefCell::new(None)),
            refresh_backup_archive: Rc::new(RefCell::new(None)),
        }
    }

    /// Release all cross-card hook closures cleanly when the domain viewport is destroyed.
    pub(super) fn clear_hooks(&self) {
        clear_hook(&self.sync_tunables);
        clear_hook(&self.reload_active_editor);
        clear_hook(&self.refresh_editor_catalog);
        clear_hook(&self.refresh_backup_archive);
    }

    pub fn trigger_sync_tunables(&self, snap: &KernelTunablesSnapshot) {
        if let Some(f) = clone_hook(&self.sync_tunables) {
            f(snap);
        }
    }

    pub fn trigger_reload_active_editor(&self) {
        if let Some(f) = clone_hook(&self.reload_active_editor) {
            f();
        }
    }

    pub fn trigger_refresh_editor_catalog(&self) {
        if let Some(f) = clone_hook(&self.refresh_editor_catalog) {
            f();
        }
    }

    pub fn trigger_refresh_backup_archive(&self) {
        if let Some(f) = clone_hook(&self.refresh_backup_archive) {
            f();
        }
    }
}
