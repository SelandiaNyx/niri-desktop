//! Domain 10 — 4-Sub-Tab Full-OS Configuration, Kernel & Module Governance, Health Audit,
//! Arch `.pacnew`/`.pacsave` Resolver & Snapshot/Backup Workspace (`StudioTab::ConfigsAudit`):
//!
//! - **Sub-tab `"kernel"` (`kernel_modules.rs`)**:
//!   - `"kernel-tunables"`: Quick THP (`madvise`/`always`/`never`), VM/gaming sysctl presets,
//!     and `/etc/pacman.conf` `ParallelDownloads`/`Color` controls via Polkit.
//!   - `"kernel-modules"`: Live zero-spawn `/proc/modules` inspector plus isolated
//!     `/etc/modules-load.d/99-selandia-studio.conf` (boot auto-load) and
//!     `/etc/modprobe.d/99-selandia-blacklist.conf` (blacklist) drop-in controls with strict
//!     validation and critical boot/storage/input module protection.
//!   - `"configs-user-env"`: Isolated `$XDG_CONFIG_HOME/environment.d/61-selandia-user-env.conf`
//!     user session environment variable editor with preset hints and atomic `0600` persistence.
//! - **Sub-tab `"editor"` (`config_editor.rs`)**:
//!   - `"configs-editor"`: 3-category (`NiriModules` / `DesktopApps` / `ReadOnlySystemEtc`)
//!     configuration editor with cross-category search, unified diff preview, syntax validation,
//!     atomic backup save, Polkit elevation, one-click undo, and keyboard shortcuts.
//! - **Sub-tab `"audit"` (`pacnew_audit.rs`)**:
//!   - `"system-audit"`: 7-layer read-only system health diagnostic (`run_seven_layer_health_audit`).
//!   - `"pacnew-resolver"`: Bounded `/etc` `.pacnew`/`.pacsave` scanner, unified diff inspector,
//!     and Polkit-authenticated backup-before-apply / backup-before-remove actions.
//! - **Sub-tab `"backup"` (`backup_reset.rs`)**:
//!   - `"kdl-snapshots"`: KDL point-in-time snapshot manager & transactional factory defaults.
//!   - `"config-backups-history"`: Local `.bak` archive browser under
//!     `$XDG_STATE_HOME/selandia-niri/config-backups/` with content preview & safe pruning.
//!   - `"configs-portable-bundle"`: Portable `.tar.gz` migration bundle exporter, tar-slip-safe
//!     previewer, and `niri validate -c` + backup-protected transactional importer.
//!
//! - **Explicitly does NOT touch**: `domains/mod.rs`, `window.rs`, Domains 1–9, or `selandia-sys`.
//! - **Fault-isolation & safety boundaries**: Each sub-tab owns an isolated `gtk4::ScrolledWindow`
//!   viewport registered through `coord.register_card_in_subtab` for exact `Ctrl+K` routing;
//!   cross-card sync hooks in `ConfigsAuditHooks` degrade cleanly when sibling views are unmounted.

mod backup_reset;
mod config_editor;
mod kernel_modules;
mod pacnew_audit;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{KernelTunablesSnapshot, SystemOpsError};

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace,
    create_subtab_scroller,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type TunablesSyncHook = Rc<RefCell<Option<Rc<dyn Fn(&KernelTunablesSnapshot)>>>>;
pub(super) type VoidSyncHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type BoolTriggerSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;

/// Preserves error diagnostics for Polkit-elevated operations instead of collapsing non-permission
/// failures into a bare boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PolkitOpError {
    CancelledOrDenied(String),
    Failed(String),
}

pub(super) fn classify_polkit_error(err: SystemOpsError) -> PolkitOpError {
    match err {
        SystemOpsError::PermissionDenied(msg) => PolkitOpError::CancelledOrDenied(msg),
        other => PolkitOpError::Failed(other.to_string()),
    }
}

/// Prevent double Tab stops on `gtk4::FlowBox` wrappers containing interactive child widgets.
pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

/// Shared Hero badge formatter so initial render and rerun audits keep the exact same format.
pub(super) fn format_hero_audit_badge(ok_count: usize, total: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("体检通过 {ok_count}/{total}")
    } else {
        format!("Audit OK {ok_count}/{total}")
    }
}

/// Weakly coupled cross-card sync handles shared across the 4 sub-tabs of Domain 10.
#[derive(Clone)]
pub(super) struct ConfigsAuditHooks {
    pub hero_badge: gtk4::Label,
    pub sync_tunables: TunablesSyncHook,
    pub reload_active_editor: VoidSyncHook,
    pub refresh_editor_catalog: VoidSyncHook,
    pub refresh_backup_archive: VoidSyncHook,
}

impl ConfigsAuditHooks {
    fn new(hero_badge: gtk4::Label) -> Self {
        Self {
            hero_badge,
            sync_tunables: Rc::new(RefCell::new(None)),
            reload_active_editor: Rc::new(RefCell::new(None)),
            refresh_editor_catalog: Rc::new(RefCell::new(None)),
            refresh_backup_archive: Rc::new(RefCell::new(None)),
        }
    }

    pub fn trigger_sync_tunables(&self, snap: &KernelTunablesSnapshot) {
        let cb = self.sync_tunables.borrow().clone();
        if let Some(f) = cb {
            f(snap);
        }
    }

    pub fn trigger_reload_active_editor(&self) {
        let cb = self.reload_active_editor.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_refresh_editor_catalog(&self) {
        let cb = self.refresh_editor_catalog.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_refresh_backup_archive(&self) {
        let cb = self.refresh_backup_archive.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }
}

fn subtab_specs(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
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

/// Construct Domain 10 (`StudioTab::ConfigsAudit`) as a modular 4-sub-tab segmented workspace.
pub fn build_configs_audit_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let catalog_all = runtime.config_mgr.catalog();
    let hero_badge_init = if let Some(ref rep) = initial.health_audit {
        format_hero_audit_badge(rep.ok_count, rep.items.len(), loc)
    } else if loc.is_zh() {
        format!("{} 份受管配置", catalog_all.len())
    } else {
        format!("{} Managed Files", catalog_all.len())
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "全系统配置治理与内核调优", "Full-OS Configuration & Kernel Governance"),
        tr(loc, "配置管理与体检", "Configs & Audit"),
        tr(
            loc,
            "调优透明大页、内存映射与内核模块；安全编辑全系统配置并预览差异，扫描处理 pacnew 更新残留、执行七层体检与快照恢复。",
            "Tune THP, VM limits, and kernel modules; edit full-OS configs with diff preview and undo; resolve Arch .pacnew files, run 7-layer audits, and manage snapshots.",
        ),
        &hero_badge_init,
    );
    outer_box.append(&hero);

    let hooks = ConfigsAuditHooks::new(hero_badge);

    let (kernel_scroller, kernel_page) = create_subtab_scroller();
    let (editor_scroller, editor_page) = create_subtab_scroller();
    let (audit_scroller, audit_page) = create_subtab_scroller();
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
    let pane = build_subtab_workspace(&subtabs);
    coord.bind_stack_motion(&pane.stack);
    outer_box.append(&pane.container);

    // Sub-tab 1 ("kernel"): Quick Kernel Tunables + Kernel Modules + Isolated Session Env
    let tune_card = kernel_modules::build_kernel_tunables_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "kernel-tunables",
        &pane.switch_to,
        "kernel",
        &kernel_scroller,
        &tune_card,
    );
    kernel_page.append(&tune_card);

    let kmod_card = kernel_modules::build_kernel_modules_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "kernel-modules",
        &pane.switch_to,
        "kernel",
        &kernel_scroller,
        &kmod_card,
    );
    kernel_page.append(&kmod_card);

    let user_env_card = kernel_modules::build_user_env_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "configs-user-env",
        &pane.switch_to,
        "kernel",
        &kernel_scroller,
        &user_env_card,
    );
    kernel_page.append(&user_env_card);

    // Sub-tab 2 ("editor"): Full-OS Categorized Configuration Editor
    let ed_card = config_editor::build_config_editor_card(runtime, coord, &hooks, &editor_page, loc);
    coord.register_card_in_subtab(
        "configs-editor",
        &pane.switch_to,
        "editor",
        &editor_scroller,
        &ed_card,
    );
    editor_page.append(&ed_card);

    // Sub-tab 3 ("audit"): 7-Layer Health Audit + Arch .pacnew/.pacsave Scanner & Resolver
    let audit_card = pacnew_audit::build_health_audit_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "system-audit",
        &pane.switch_to,
        "audit",
        &audit_scroller,
        &audit_card,
    );
    audit_page.append(&audit_card);

    let pacnew_card = pacnew_audit::build_pacnew_resolver_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "pacnew-resolver",
        &pane.switch_to,
        "audit",
        &audit_scroller,
        &pacnew_card,
    );
    audit_page.append(&pacnew_card);

    // Sub-tab 4 ("backup"): KDL Snapshots + Factory Defaults + Config Backup Archive + Portable Bundle
    let snap_card =
        backup_reset::build_snapshots_and_factory_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "kdl-snapshots",
        &pane.switch_to,
        "backup",
        &backup_scroller,
        &snap_card,
    );
    backup_page.append(&snap_card);

    let bak_archive_card = backup_reset::build_config_backups_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "config-backups-history",
        &pane.switch_to,
        "backup",
        &backup_scroller,
        &bak_archive_card,
    );
    backup_page.append(&bak_archive_card);

    let bundle_card = backup_reset::build_portable_bundle_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "configs-portable-bundle",
        &pane.switch_to,
        "backup",
        &backup_scroller,
        &bundle_card,
    );
    backup_page.append(&bundle_card);

    // Release cross-card hook closures cleanly when the domain viewport is destroyed.
    {
        let hooks_destroy = hooks;
        outer_scroller.connect_destroy(move |_| {
            *hooks_destroy.sync_tunables.borrow_mut() = None;
            *hooks_destroy.reload_active_editor.borrow_mut() = None;
            *hooks_destroy.refresh_editor_catalog.borrow_mut() = None;
            *hooks_destroy.refresh_backup_archive.borrow_mut() = None;
        });
    }

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::backup_reset::localize_snapshot_title;
    use super::config_editor::{category_label, format_count_badge};
    use super::kernel_modules::{
        format_loaded_modules_badge, format_module_state_badge, format_vm_readout,
        thp_badge_copy,
    };
    use super::pacnew_audit::{
        format_pac_count_badge, format_pac_kind_badge, format_pac_status_badge,
        sanitize_audit_text, severity_badge_copy,
    };
    use super::{PolkitOpError, classify_polkit_error, format_hero_audit_badge, subtab_specs};
    use crate::domains::BadgeKind;
    use selandia_design::{UiLocale as DesignLocale, validate_single_language_copy};
    use selandia_ipc::UiLocale;
    use selandia_sys::{
        AuditSeverity, ConfigCategory, ConfigSnapshotMeta, KernelModuleState,
        KernelTunablesSnapshot, PacFileEntry, PacFileKind,
    };
    use std::path::PathBuf;

    #[test]
    fn subtab_labels_categories_audit_and_new_domain_copy_obey_single_locale() {
        for loc in UiLocale::ALL {
            for (_slug, title, _icon) in subtab_specs(loc) {
                validate_single_language_copy(loc, title)
                    .unwrap_or_else(|e| panic!("subtab title {title:?} ({loc}) -> {e}"));
            }
        }

        for cat in [
            ConfigCategory::NiriModules,
            ConfigCategory::DesktopApps,
            ConfigCategory::ReadOnlySystemEtc,
        ] {
            for (loc, d_loc) in [
                (UiLocale::ZhCn, DesignLocale::ZhCn),
                (UiLocale::EnUs, DesignLocale::EnUs),
            ] {
                let lbl = category_label(cat, loc);
                assert!(!lbl.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()));
            }
        }

        // Verify ALL catalog entry titles and descriptions obey single-language UI copy!
        let mgr = selandia_sys::ConfigFilesManager::from_default_paths();
        for entry in mgr.catalog() {
            assert_eq!(
                validate_single_language_copy(DesignLocale::ZhCn, &entry.title_zh),
                Ok(()),
                "invalid title_zh for {}: {:?}",
                entry.id,
                entry.title_zh
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::EnUs, &entry.title_en),
                Ok(()),
                "invalid title_en for {}: {:?}",
                entry.id,
                entry.title_en
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::ZhCn, &entry.description_zh),
                Ok(()),
                "invalid description_zh for {}: {:?}",
                entry.id,
                entry.description_zh
            );
            assert_eq!(
                validate_single_language_copy(DesignLocale::EnUs, &entry.description_en),
                Ok(()),
                "invalid description_en for {}: {:?}",
                entry.id,
                entry.description_en
            );
        }

        // Verify kernel tunables & module badges/readouts obey single-language UI copy!
        let snap = KernelTunablesSnapshot {
            thp_enabled: "madvise".into(),
            thp_defrag: "defer+madvise".into(),
            vm_swappiness: Some(60),
            vm_max_map_count: Some(1_048_576),
            vm_vfs_cache_pressure: Some(50),
            pacman_parallel_downloads: Some(10),
            pacman_color_enabled: true,
        };
        for (loc, d_loc) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            for mode in ["madvise", "always", "never", "unavailable"] {
                let (txt, _) = thp_badge_copy(mode, loc);
                assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
            }
            assert_eq!(
                validate_single_language_copy(d_loc, &format_vm_readout(&snap, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(d_loc, &format_count_badge(12, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(d_loc, &format_loaded_modules_badge(140, loc)),
                Ok(())
            );
            for st in [
                KernelModuleState::Live,
                KernelModuleState::Loading,
                KernelModuleState::Unloading,
            ] {
                let (st_txt, _) = format_module_state_badge(&st, loc);
                assert_eq!(validate_single_language_copy(d_loc, st_txt), Ok(()));
            }
            for count in [0_usize, 3] {
                let (pac_txt, _) = format_pac_count_badge(count, loc);
                assert_eq!(validate_single_language_copy(d_loc, &pac_txt), Ok(()));
            }
            for kind in [PacFileKind::Pacnew, PacFileKind::Pacsave] {
                assert_eq!(
                    validate_single_language_copy(d_loc, format_pac_kind_badge(kind)),
                    Ok(())
                );
            }
        }

        // Verify PacFileEntry status badges across all conditions
        let sample_pac = PacFileEntry {
            kind: PacFileKind::Pacnew,
            pac_path: PathBuf::from("/etc/pacman.conf.pacnew"),
            live_path: PathBuf::from("/etc/pacman.conf"),
            relative_pac_path: "pacman.conf.pacnew".into(),
            relative_live_path: "pacman.conf".into(),
            live_exists: true,
            requires_root_read: false,
            is_binary: false,
            is_sensitive_auth: false,
            identical: false,
            diff_text: Some("--- a/pacman.conf\n+++ b/pacman.conf\n+Color\n".into()),
        };
        for loc in UiLocale::ALL {
            for variant in [
                sample_pac.clone(),
                PacFileEntry {
                    is_sensitive_auth: true,
                    ..sample_pac.clone()
                },
                PacFileEntry {
                    requires_root_read: true,
                    ..sample_pac.clone()
                },
                PacFileEntry {
                    identical: true,
                    ..sample_pac.clone()
                },
                PacFileEntry {
                    live_exists: false,
                    ..sample_pac.clone()
                },
            ] {
                let (txt, _) = format_pac_status_badge(&variant, loc);
                validate_single_language_copy(loc, txt).unwrap();
            }
        }

        let (ok_zh, kind_ok) = severity_badge_copy(AuditSeverity::Ok, UiLocale::ZhCn);
        assert_eq!(ok_zh, "正常");
        assert!(matches!(kind_ok, BadgeKind::Ok));
        let (err_en, kind_err) = severity_badge_copy(AuditSeverity::Error, UiLocale::EnUs);
        assert_eq!(err_en, "Error");
        assert!(matches!(kind_err, BadgeKind::Err));

        let sanitized = sanitize_audit_text(
            "Pipeline check failed with timeout",
            "检测到系统链路异常，请展开查看详情",
            "Pipeline check failed with timeout",
            UiLocale::ZhCn,
        );
        assert_eq!(sanitized, "检测到系统链路异常，请展开查看详情");

        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, &format_hero_audit_badge(6, 7, loc)).unwrap();
        }
        assert_eq!(
            classify_polkit_error(selandia_sys::SystemOpsError::PermissionDenied("cancelled".into())),
            PolkitOpError::CancelledOrDenied("cancelled".into())
        );
        assert_eq!(
            classify_polkit_error(selandia_sys::SystemOpsError::CommandFailed("exit 1".into())),
            PolkitOpError::Failed("command failed: exit 1".into())
        );

        let meta = ConfigSnapshotMeta {
            id: "manual-123".into(),
            label: "pre-edit".into(),
            created_at_ms: 1_700_000_000_000,
            file_count: 5,
            snapshot_dir: PathBuf::from("/tmp/snap"),
        };
        assert_eq!(localize_snapshot_title(&meta, 0, UiLocale::ZhCn), "配置恢复快照 #01");
        assert_eq!(localize_snapshot_title(&meta, 1, UiLocale::EnUs), "pre-edit");
    }
}
