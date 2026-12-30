//! Domain 10 — 4-Sub-Tab Full-OS Configuration, Kernel & Module Governance, Health Audit,
//! Arch `.pacnew`/`.pacsave` Resolver & Snapshot/Backup Workspace (`StudioTab::ConfigsAudit`):
//!
//! - **What this file owns**: Thin facade re-exporting Domain 10's shared hooks/helpers and
//!   assembling the 4-sub-tab segmented workspace in [`build_configs_audit_domain`], keeping the
//!   public signature 100% compatible with `window/rebuild_ui.rs` and releasing cross-card hooks
//!   on teardown.
//! - **Sibling layout**:
//!   - `sync_hooks`: [`ConfigsAuditHooks`], hook slot aliases,
//!     [`set_flow_children_unfocusable`], and
//!     [`format_hero_audit_badge`].
//!   - `subtabs`: [`subtab_specs`] metadata and per-sub-tab card assembly / `Ctrl+K` registration.
//!   - `tests`: display-free unit tests for sub-tab copy, catalog entries, badges, and errors.
//!   - Existing card subdirs (`kernel_modules/`, `config_editor/`, `pacnew_audit/`, `backup_reset/`)
//!     own their individual card UIs and are unchanged by this facade.
//! - **Explicitly does NOT touch**: `domains/mod.rs`, `window.rs`, Domains 1–9, or `niridesk-sys`.
//! - **Fault-isolation & safety boundaries**: Each sub-tab owns an isolated `gtk4::ScrolledWindow`
//!   viewport registered through `coord.register_card_in_subtab` for exact `Ctrl+K` routing;
//!   cross-card sync hooks in [`ConfigsAuditHooks`] degrade cleanly when sibling views unmount and
//!   clear deterministically inside `connect_destroy`.

mod backup_reset;
mod config_editor;
mod kernel_modules;
mod pacnew_audit;
mod subtabs;
mod sync_hooks;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;

use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

// Reuse only the bounded, literal preview pane. Each feature owns its
// target policy, validation and commit callback.
pub(crate) use config_editor::{review_pane, review_path};
pub(super) use subtabs::subtab_specs;
pub(super) use sync_hooks::{
    BoolTriggerSlot, ConfigsAuditHooks, VoidSyncHook,
    format_hero_audit_badge, set_flow_children_unfocusable,
};

fn catalog_pending(loc: niridesk_ipc::UiLocale) -> &'static str {
    niridesk_design::tr(loc, "读取配置列表…", "Loading files…")
}

/// Construct Domain 10 (`StudioTab::ConfigsAudit`) as a modular 4-sub-tab segmented workspace.
pub fn build_configs_audit_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let hero_badge_init = if let Some(ref rep) = initial.health_audit {
        format_hero_audit_badge(rep.ok_count, rep.items.len(), loc)
    } else {
        // Catalog scanning can traverse many /etc and dotfile directories.
        // Reuse the editor's generation-checked result after the first frame.
        catalog_pending(loc).to_owned()
    };

    let (kernel_scroller, kernel_page) = create_subtab_scroller();
    let (editor_scroller, editor_page) = create_subtab_scroller();
    editor_page.set_vexpand(true);
    let (audit_scroller, audit_page) = create_subtab_scroller();
    audit_page.set_vexpand(true);
    let (backup_scroller, backup_page) = create_subtab_scroller();

    let meta = subtab_specs(loc);
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            kernel_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            editor_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            audit_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            backup_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&hero_badge_init, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hooks = ConfigsAuditHooks::new(frame.status_badge);

    let target = |slug, scroller, page| subtabs::SubtabTarget {
        slug,
        switch_to: &pane.switch_to,
        scroller,
        page,
    };

    subtabs::populate_kernel_subtab(
        runtime,
        coord,
        &hooks,
        &target("kernel", &kernel_scroller, &kernel_page),
        loc,
    );
    subtabs::populate_editor_subtab(
        runtime,
        coord,
        &hooks,
        &target("editor", &editor_scroller, &editor_page),
        loc,
    );
    subtabs::populate_audit_subtab(
        runtime,
        initial,
        coord,
        &hooks,
        &target("audit", &audit_scroller, &audit_page),
        loc,
    );
    subtabs::populate_backup_subtab(
        runtime,
        initial,
        coord,
        &hooks,
        &target("backup", &backup_scroller, &backup_page),
        loc,
    );

    // Release cross-card hook closures cleanly when the domain viewport is destroyed.
    {
        let hooks_destroy = hooks;
        outer_scroller.connect_destroy(move |_| {
            hooks_destroy.clear_hooks();
        });
    }

    outer_scroller
}
