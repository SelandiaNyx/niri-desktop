//! Shared state, cross-card synchronization hooks, and
//! formatting helpers for Domain 8 (`StudioTab::PackagesSecurity`).
//!
//! - **Owns**: `AppControlShared`, `DomainSyncHooks`, `PkgBrowserTab`, `PkgSortMode`,
//!   `confirm_suggested_action`, `debounce_search`,
//!   `sync_after_package_mutation`, and
//!   shared Polkit package feedback helpers.
//! - **Does NOT own**: UI card construction (`app_store`, `repo_upgrade`, `installed_autostart`,
//!   `firewall_ports`, `containers`) or any `niridesk-sys` implementation.
//! - **Fault isolation**: every refresh hook is an optional `Rc<RefCell<Option<...>>>` invoked
//!   only after generation-scoped async callbacks verify the window is still alive, and each card
//!   clears its registered hook slot on `connect_destroy` to avoid strong reference cycles.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchPackageReport, CpuTopologyInfo, CuratedAppEntry, DesktopAppEntry,
    GpuLaunchMode, InstalledPackageInfo,
};

use crate::domains::DesktopAppIndex;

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

/// Shared mutable state synchronized across App Store, Repo Search, Package Summary, and
/// Installed Applications cards.
#[derive(Clone)]
pub(super) struct AppControlShared {
    pub scans: Rc<super::catalog_sync::CatalogScans>,
    pub desktop_apps: Rc<RefCell<Vec<DesktopAppEntry>>>,
    pub app_index: Rc<RefCell<DesktopAppIndex>>,
    pub installed_pkgs: Rc<RefCell<Vec<InstalledPackageInfo>>>,
    pub orphan_pkgs: Rc<RefCell<Vec<String>>>,
    pub autostart: Rc<super::installed_autostart::AutostartState>,
    pub gpu_prefs: Rc<RefCell<HashMap<String, GpuLaunchMode>>>,
    pub cpu_prefs: Rc<RefCell<HashMap<String, Vec<u32>>>>,
    pub cpu_topo: Rc<RefCell<CpuTopologyInfo>>,
    pub curated_entries: Rc<RefCell<Vec<CuratedAppEntry>>>,
    /// Becomes `true` once the initial async `probe_curated_app_store` scan finishes.
    pub curated_loaded: Rc<Cell<bool>>,
    pub aur_helper: Rc<RefCell<Option<String>>>,
}

pub(super) type VoidHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type ReportHook = Rc<RefCell<Option<Rc<dyn Fn(&DomainSyncHooks, ArchPackageReport, bool)>>>>;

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
    pub refresh_aur_onboarding_ui: VoidHook,
    pub refresh_deprecated_migration_ui: VoidHook,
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
            refresh_aur_onboarding_ui: Rc::new(RefCell::new(None)),
            refresh_deprecated_migration_ui: Rc::new(RefCell::new(None)),
        }
    }

    /// Buttons retain their renderers. A renderer needs these hooks to build each row,
    /// so retaining it again here would keep the entire page alive after a rebuild.
    pub fn bind_renderer(slot: &VoidHook, renderer: &Rc<dyn Fn()>) {
        let weak = Rc::downgrade(renderer);
        *slot.borrow_mut() = Some(Rc::new(move || {
            if let Some(render) = weak.upgrade() {
                render();
            }
        }));
    }

    fn trigger_void(slot: &VoidHook) {
        let cb = slot.borrow().clone();
        if let Some(f) = cb { f(); }
    }

    pub fn trigger_store(&self) { Self::trigger_void(&self.refresh_store_ui); }
    pub fn trigger_repo(&self) { Self::trigger_void(&self.refresh_repo_ui); }
    pub fn trigger_browser(&self) { Self::trigger_void(&self.refresh_browser_ui); }
    pub fn trigger_inventory(&self, rep: ArchPackageReport, refresh_updates: bool) {
        let cb = self.refresh_inventory_ui.borrow().clone();
        if let Some(f) = cb { f(self, rep, refresh_updates); }
    }
    pub fn trigger_ports_rules(&self) { Self::trigger_void(&self.refresh_ports_rules); }
    pub fn trigger_live_containers(&self) { Self::trigger_void(&self.refresh_live_containers_ui); }
    pub fn trigger_aur_onboarding(&self) { Self::trigger_void(&self.refresh_aur_onboarding_ui); }
    pub fn trigger_deprecated_migration(&self) { Self::trigger_void(&self.refresh_deprecated_migration_ui); }
}

pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

/// Present a non-destructive `Suggested` confirmation dialog for safe/positive privileged actions.
pub(super) fn confirm_suggested_action(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    let cancel_label = if niridesk_design::contains_cjk(accept_label)
        || niridesk_design::contains_cjk(heading)
    {
        "取消"
    } else {
        "Cancel"
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_cb = RefCell::new(Some(on_confirm));
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm"
                && let Some(cb) = confirm_cb.borrow_mut().take()
            {
                cb();
            }
        },
    );
}

/// Cancel a tracked `glib::SourceId`, releasing `RefMut` before calling `remove()`.
fn cancel_timer_slot(slot: &RefCell<Option<glib::SourceId>>) {
    if let Some(src) = slot.try_borrow_mut().ok().and_then(|mut s| s.take()) { src.remove(); }
}

/// Schedule a debounced UI callback for `SearchEntry` edits and cancel pending timers on unmap/destroy.
pub(super) fn connect_debounced_search(
    entry: &gtk4::SearchEntry,
    delay_ms: u64,
    callback: impl Fn() + 'static,
) {
    let timer_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let cb = Rc::new(callback);
    {
        let (slot, cb_c) = (Rc::clone(&timer_slot), Rc::clone(&cb));
        entry.connect_search_changed(move |e| {
            cancel_timer_slot(&slot);
            let (slot_done, cb_done, entry_w) = (Rc::clone(&slot), Rc::clone(&cb_c), e.downgrade());
            let src = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                if let Ok(mut s) = slot_done.try_borrow_mut() { s.take(); }
                if entry_w.upgrade().is_some() { cb_done(); }
            });
            if let Ok(mut s) = slot.try_borrow_mut() { *s = Some(src); }
        });
    }
    let slot_unmap = Rc::clone(&timer_slot);
    entry.connect_unmap(move |_| cancel_timer_slot(&slot_unmap));
    entry.connect_destroy(move |_| cancel_timer_slot(&timer_slot));
}

pub(super) use crate::domains::sanitize::sanitize_single_line;

pub(super) fn format_hero_pkg_badge(installed_count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("pacman 已安装 {installed_count} 项"),
        UiLocale::EnUs => format!("{installed_count} Packages Installed"),
    }
}

pub(super) fn format_aur_badge_text(aur_helper: Option<&str>, locale: UiLocale) -> String {
    let clean = aur_helper.map(|h| sanitize_single_line(h, 64)).filter(|h| !h.is_empty());
    match (clean.as_deref(), locale) {
        (Some(h), UiLocale::ZhCn) => format!("AUR 助手：{h}"),
        (Some(h), UiLocale::EnUs) => format!("AUR Helper: {h}"),
        (None, UiLocale::ZhCn) => "官方仓库 pacman".to_string(),
        (None, UiLocale::EnUs) => "Official pacman".to_string(),
    }
}

pub(super) use super::catalog_sync::sync_after_package_mutation;
