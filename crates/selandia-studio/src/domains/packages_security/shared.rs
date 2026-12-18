//! Shared state, cross-card synchronization hooks, terminal maintenance launcher, and
//! formatting helpers for Domain 8 (`StudioTab::PackagesSecurity`).
//!
//! - **Owns**: `AppControlShared`, `DomainSyncHooks`, `PkgBrowserTab`, `PkgSortMode`,
//!   `BrowserRenderState`, `spawn_terminal_command`, `sync_after_package_mutation`, and
//!   shared Polkit package feedback helpers.
//! - **Does NOT own**: UI card construction (`app_store`, `repo_upgrade`, `installed_autostart`,
//!   `firewall_ports`, `containers`) or any `selandia-sys` implementation.
//! - **Fault isolation**: every refresh hook is an optional `Rc<RefCell<Option<...>>>` invoked
//!   only after generation-scoped async callbacks verify the window is still alive.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::Stdio;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ArchPackageReport, AutostartEntry, CpuTopologyInfo, CuratedAppEntry, DesktopAppEntry,
    GpuLaunchMode, InstalledPackageInfo, SystemOpsError, probe_arch_packages,
    probe_curated_app_store, scan_desktop_apps,
};

use crate::domains::{DesktopAppIndex, DomainCoordinator};
use crate::runtime::StudioRuntime;

pub(super) const PKG_BROWSER_DEFAULT_LIMIT: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PkgBrowserTab {
    DesktopApps,
    Autostart,
    Explicit,
    Foreign,
    Orphans,
    AllPackages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PkgSortMode {
    Name,
    Size,
}

pub(super) struct BrowserRenderState<'a> {
    pub tab: PkgBrowserTab,
    pub sort: PkgSortMode,
    pub query: &'a str,
    pub show_all: bool,
}

/// Shared mutable state synchronized across App Store, Repo Search, Package Summary, and
/// Installed Applications cards.
#[derive(Clone)]
pub(super) struct AppControlShared {
    pub desktop_apps: Rc<RefCell<Vec<DesktopAppEntry>>>,
    pub app_index: Rc<RefCell<DesktopAppIndex>>,
    pub installed_pkgs: Rc<RefCell<Vec<InstalledPackageInfo>>>,
    pub orphan_pkgs: Rc<RefCell<Vec<String>>>,
    pub autostart_entries: Rc<RefCell<Vec<AutostartEntry>>>,
    pub gpu_prefs: Rc<RefCell<HashMap<String, GpuLaunchMode>>>,
    pub cpu_prefs: Rc<RefCell<HashMap<String, Vec<u32>>>>,
    pub cpu_topo: Rc<CpuTopologyInfo>,
    pub curated_entries: Rc<RefCell<Vec<CuratedAppEntry>>>,
    /// Guards privileged `pacman` Polkit operations so only one DB transaction runs at a time.
    pub pkg_op_busy: Rc<Cell<bool>>,
    pub aur_helper: Rc<RefCell<Option<String>>>,
}

pub(super) type VoidHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type ReportHook = Rc<RefCell<Option<Rc<dyn Fn(ArchPackageReport)>>>>;

/// Weakly coupled cross-card refresh callbacks so a mutation in one sub-tab keeps sibling cards
/// (Store, Repo Search, Summary, Installed Browser, Firewall/Ports, Live Containers) consistent without tight loops.
#[derive(Clone)]
pub(super) struct DomainSyncHooks {
    pub hero_badge: gtk4::Label,
    pub refresh_store_ui: VoidHook,
    pub refresh_repo_ui: VoidHook,
    pub refresh_browser_ui: VoidHook,
    pub refresh_inventory_ui: ReportHook,
    pub refresh_ports_rules: VoidHook,
    pub refresh_live_containers_ui: VoidHook,
}

impl DomainSyncHooks {
    pub fn new(hero_badge: gtk4::Label) -> Self {
        Self {
            hero_badge,
            refresh_store_ui: Rc::new(RefCell::new(None)),
            refresh_repo_ui: Rc::new(RefCell::new(None)),
            refresh_browser_ui: Rc::new(RefCell::new(None)),
            refresh_inventory_ui: Rc::new(RefCell::new(None)),
            refresh_ports_rules: Rc::new(RefCell::new(None)),
            refresh_live_containers_ui: Rc::new(RefCell::new(None)),
        }
    }

    pub fn trigger_store(&self) {
        let cb = self.refresh_store_ui.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_repo(&self) {
        let cb = self.refresh_repo_ui.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_browser(&self) {
        let cb = self.refresh_browser_ui.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_inventory(&self, rep: ArchPackageReport) {
        let cb = self.refresh_inventory_ui.borrow().clone();
        if let Some(f) = cb {
            f(rep);
        }
    }

    pub fn trigger_ports_rules(&self) {
        let cb = self.refresh_ports_rules.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_live_containers(&self) {
        let cb = self.refresh_live_containers_ui.borrow().clone();
        if let Some(f) = cb {
            f();
        }
    }
}

pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

pub(super) fn format_hero_pkg_badge(installed_count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("pacman 已安装 {installed_count} 项"),
        UiLocale::EnUs => format!("{installed_count} Packages Installed"),
    }
}

pub(super) fn format_aur_badge_text(aur_helper: Option<&str>, locale: UiLocale) -> String {
    match (aur_helper, locale) {
        (Some(h), UiLocale::ZhCn) => format!("AUR 助手：{h}"),
        (Some(h), UiLocale::EnUs) => format!("AUR Helper: {h}"),
        (None, UiLocale::ZhCn) => "官方仓库 pacman".to_string(),
        (None, UiLocale::EnUs) => "Official pacman".to_string(),
    }
}

pub(super) fn toast_polkit_package_error(
    coord: &DomainCoordinator,
    err: &SystemOpsError,
    action_zh: &str,
    action_en: &str,
    loc: UiLocale,
) {
    match err {
        SystemOpsError::PermissionDenied(_) => {
            coord.toast(tr(
                loc,
                "已取消 Polkit 授权，软件包状态未变更。",
                "Polkit authentication cancelled; packages unchanged.",
            ));
        }
        other => {
            let msg = match loc {
                UiLocale::ZhCn => format!("{action_zh}失败：{other}"),
                UiLocale::EnUs => format!("Failed to {action_en}: {other}"),
            };
            coord.toast(&msg);
        }
    }
}

/// Re-probe curated store, local pacman inventory, and desktop applications after any Polkit
/// install, uninstall, or safe system upgrade completes.
pub(super) fn sync_after_package_mutation(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let shared_done = shared.clone();
    let hooks_done = hooks.clone();
    coord.spawn_scoped(
        runtime,
        async move {
            let (curated_res, apps_res, pkg_rep) = tokio::join!(
                tokio::task::spawn_blocking(probe_curated_app_store),
                tokio::task::spawn_blocking(scan_desktop_apps),
                probe_arch_packages(false),
            );
            (
                curated_res.unwrap_or_default(),
                apps_res.unwrap_or_default(),
                pkg_rep,
            )
        },
        move |(curated, apps, rep)| {
            *shared_done.curated_entries.borrow_mut() = curated;
            let new_idx = DesktopAppIndex::from_apps(&apps);
            *shared_done.desktop_apps.borrow_mut() = apps;
            *shared_done.app_index.borrow_mut() = new_idx;
            *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages.clone();
            *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
            *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();

            hooks_done
                .hero_badge
                .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
            hooks_done.trigger_store();
            hooks_done.trigger_repo();
            hooks_done.trigger_inventory(rep);
            hooks_done.trigger_browser();
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_terminal_command(
    argv_res: Result<Vec<String>, SystemOpsError>,
    ok_msg: &str,
    err_prefix: &str,
    invalid_msg: &str,
    cmd_lbl: Option<&gtk4::Label>,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let Ok(argv) = argv_res else {
        if let Some(lbl) = cmd_lbl {
            lbl.set_text(invalid_msg);
        }
        coord.toast(invalid_msg);
        return;
    };
    if argv.is_empty() {
        return;
    }
    match std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            if let Some(lbl) = cmd_lbl {
                lbl.set_text(ok_msg);
            }
            coord.toast(ok_msg);
        }
        Err(err) => {
            let msg = match locale {
                UiLocale::ZhCn => format!("{err_prefix}：{err}"),
                UiLocale::EnUs => format!("{err_prefix}: {err}"),
            };
            if let Some(lbl) = cmd_lbl {
                lbl.set_text(&msg);
            }
            coord.toast(&msg);
        }
    }
}
