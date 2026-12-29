//! Sub-tab metadata and card assembly for Studio Domain 10 (`StudioTab::ConfigsAudit`).
//!
//! - **What this file owns**:
//!   - [`subtab_specs`]: single-language `(slug, label, symbolic_icon)` descriptors for all 4
//!     sub-tabs (`"kernel"`, `"editor"`, `"audit"`, `"backup"`).
//!   - `populate_*_subtab` builders: attach each card to its isolated vertical sub-tab page and
//!     register its exact `Ctrl+K` jump ID via `coord.register_card_in_subtab`.
//! - **Does NOT own**: Card internals (delegated to `kernel_modules/`, `config_editor/`,
//!   `pacnew_audit/`, and `backup_reset/`), outer workspace frame construction (`mod.rs`), or
//!   cross-card hook state (`sync_hooks.rs`).
//! - **Fault-isolation boundary**: Each sub-tab populates only its own `ScrolledWindow` and
//!   content `gtk4::Box`; jump IDs match `search_jump` 1:1.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{ConfigsAuditHooks, backup_reset, config_editor, kernel_modules, pacnew_audit};
use crate::domains::{DomainCoordinator, SubtabSwitchFn};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Single-language metadata `(slug, label, symbolic_icon)` for Domain 10's 4 sub-tabs.
pub(in crate::domains) fn subtab_specs(
    loc: UiLocale,
) -> [(&'static str, &'static str, &'static str); 4] {
    [
        (
            "kernel",
            tr(loc, "内核与模块调优", "Kernel & Modules"),
            "applications-system-symbolic",
        ),
        (
            "editor",
            tr(loc, "全系统配置编辑", "Config Editor"),
            "accessories-text-editor-symbolic",
        ),
        (
            "audit",
            tr(loc, "健康体检与 Pacnew", "Audit & Pacnew"),
            "security-high-symbolic",
        ),
        (
            "backup",
            tr(loc, "备份与出厂重置", "Backup & Reset"),
            "document-revert-symbolic",
        ),
    ]
}

/// Shared navigation target passed to each sub-tab populator for jump registration.
pub(super) struct SubtabTarget<'a> {
    pub(super) slug: &'static str,
    pub(super) switch_to: &'a SubtabSwitchFn,
    pub(super) scroller: &'a gtk4::ScrolledWindow,
    pub(super) page: &'a gtk4::Box,
}

fn attach_card<W: IsA<gtk4::Widget>>(
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    card_id: &'static str,
    widget: &W,
) {
    coord.register_card_in_subtab(
        card_id,
        target.switch_to,
        target.slug,
        target.scroller,
        widget,
    );
    target.page.append(widget);
}

/// Sub-tab 1 (`"kernel"`): Quick Kernel Tunables + Kernel Modules + Isolated Session Env.
pub(super) fn populate_kernel_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let tune_card = kernel_modules::build_kernel_tunables_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "kernel-tunables", &tune_card);

    let package = kernel_modules::build_pacman_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "pacman-options", &package);

    let kmod_card = kernel_modules::build_kernel_modules_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "kernel-modules", &kmod_card);

    let user_env_card = kernel_modules::build_user_env_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "configs-user-env", &user_env_card);
}

/// Sub-tab 2 (`"editor"`): Full-OS Categorized Configuration Editor.
pub(super) fn populate_editor_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let ed_card = config_editor::build_config_editor_card(runtime, coord, hooks, target.page, loc);
    attach_card(coord, target, "configs-editor", &ed_card);
}

/// Sub-tab 3 (`"audit"`): 7-Layer Health Audit + Arch `.pacnew`/`.pacsave` Scanner & Resolver.
pub(super) fn populate_audit_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let audit_card = pacnew_audit::build_health_audit_card(runtime, initial, coord, hooks, loc);
    attach_card(coord, target, "system-audit", &audit_card);

    let pacnew_card = pacnew_audit::build_pacnew_resolver_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "pacnew-resolver", &pacnew_card);
}

/// Sub-tab 4 (`"backup"`): KDL Snapshots + Factory Defaults + Backup Archive + Portable Bundle.
pub(super) fn populate_backup_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let snap_card =
        backup_reset::build_snapshots_and_factory_card(runtime, initial, coord, hooks, loc);
    attach_card(coord, target, "kdl-snapshots", &snap_card);

    let bak_archive_card = backup_reset::build_config_backups_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "config-backups-history", &bak_archive_card);

    let bundle_card = backup_reset::build_portable_bundle_card(runtime, coord, hooks, loc);
    attach_card(coord, target, "configs-portable-bundle", &bundle_card);
}
