//! Shared state, cross-card synchronization hooks, terminal maintenance launcher, and
//! formatting helpers for Domain 8 (`StudioTab::PackagesSecurity`).
//!
//! - **Owns**: `AppControlShared`, `DomainSyncHooks`, `PkgBrowserTab`, `PkgSortMode`,
//!   `BrowserRenderState`, `confirm_suggested_action`, `debounce_search`,
//!   `spawn_terminal_command_with_refresh`, `sync_after_package_mutation`, and
//!   shared Polkit package feedback helpers.
//! - **Does NOT own**: UI card construction (`app_store`, `repo_upgrade`, `installed_autostart`,
//!   `firewall_ports`, `containers`) or any `niridesk-sys` implementation.
//! - **Fault isolation**: every refresh hook is an optional `Rc<RefCell<Option<...>>>` invoked
//!   only after generation-scoped async callbacks verify the window is still alive, and each card
//!   clears its registered hook slot on `connect_destroy` to avoid strong reference cycles.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchPackageReport, AutostartEntry, CpuTopologyInfo, CuratedAppEntry, DesktopAppEntry,
    GpuLaunchMode, InstalledPackageInfo, SystemOpsError, probe_arch_packages,
    probe_curated_app_store, scan_desktop_apps,
};

use crate::domains::{DesktopAppIndex, DomainCoordinator};
use crate::runtime::StudioRuntime;

pub(super) const PKG_BROWSER_DEFAULT_LIMIT: usize = 160;
const SANITIZED_TERM_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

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
    pub cpu_topo: Rc<RefCell<CpuTopologyInfo>>,
    pub curated_entries: Rc<RefCell<Vec<CuratedAppEntry>>>,
    /// Becomes `true` once the initial async `probe_curated_app_store` scan finishes.
    pub curated_loaded: Rc<Cell<bool>>,
    /// Guards privileged `pacman` Polkit operations so only one DB transaction runs at a time.
    pub pkg_op_busy: Rc<Cell<bool>>,
    pub aur_helper: Rc<RefCell<Option<String>>>,
}

pub(super) type VoidHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type ReportHook = Rc<RefCell<Option<Rc<dyn Fn(ArchPackageReport, bool)>>>>;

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

    fn trigger_void(slot: &VoidHook) {
        let cb = slot.borrow().clone();
        if let Some(f) = cb { f(); }
    }

    pub fn trigger_store(&self) { Self::trigger_void(&self.refresh_store_ui); }
    pub fn trigger_repo(&self) { Self::trigger_void(&self.refresh_repo_ui); }
    pub fn trigger_browser(&self) { Self::trigger_void(&self.refresh_browser_ui); }
    pub fn trigger_inventory(&self, rep: ArchPackageReport, refresh_updates: bool) {
        let cb = self.refresh_inventory_ui.borrow().clone();
        if let Some(f) = cb { f(rep, refresh_updates); }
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
    dialog.set_default_response(Some("confirm"));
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

/// Canonical 17-char Unicode Bidi, word-joiner, zero-width, and BOM format filter.
const fn is_bidi_or_invisible(ch: char) -> bool {
    matches!(ch, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 { return String::new(); }
    let (mut out, mut len, mut sp, mut truncated) = (String::new(), 0_usize, false, false);
    for ch in raw.chars() {
        if ch.is_whitespace() {
            sp |= !out.is_empty();
        } else if !ch.is_control() && !is_bidi_or_invisible(ch) {
            if len.saturating_add(usize::from(sp) + 1) > max_chars { truncated = true; break; }
            if std::mem::take(&mut sp) { out.push(' '); len += 1; }
            out.push(ch); len += 1;
        }
    }
    if truncated {
        if max_chars == 1 { return "…".to_string(); }
        while len >= max_chars && out.pop().is_some() { len -= 1; }
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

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
            let err_disp = sanitize_single_line(&other.to_string(), 160);
            let msg = match loc {
                UiLocale::ZhCn => format!("{action_zh}失败：{err_disp}"),
                UiLocale::EnUs => format!("Failed to {action_en}: {err_disp}"),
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
    clear_pending_updates: bool,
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
                curated_res.ok(),
                apps_res.ok(),
                pkg_rep,
            )
        },
        move |(curated_opt, apps_opt, rep)| {
            if let Some(curated) = curated_opt {
                *shared_done.curated_entries.borrow_mut() = curated;
                shared_done.curated_loaded.set(true);
            }
            if let Some(apps) = apps_opt {
                let new_idx = DesktopAppIndex::from_apps(&apps);
                *shared_done.desktop_apps.borrow_mut() = apps;
                *shared_done.app_index.borrow_mut() = new_idx;
            }
            *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages.clone();
            *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
            *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();

            hooks_done
                .hero_badge
                .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
            hooks_done.trigger_store();
            hooks_done.trigger_repo();
            hooks_done.trigger_inventory(rep, clear_pending_updates);
            hooks_done.trigger_browser();
            hooks_done.trigger_aur_onboarding();
            hooks_done.trigger_deprecated_migration();
        },
    );
}

fn is_safe_env_value(val: &OsStr) -> bool {
    let b = val.as_bytes();
    !b.is_empty() && !b.iter().any(u8::is_ascii_control)
}
fn is_safe_abs_path(val: &OsStr) -> bool {
    is_safe_env_value(val)
        && val.as_bytes().starts_with(b"/")
        && !Path::new(val).components().any(|c| matches!(c, Component::ParentDir))
}
fn is_safe_wayland_display(val: &OsStr) -> bool {
    let b = val.as_bytes();
    is_safe_env_value(val) && if b.starts_with(b"/") { is_safe_abs_path(val) } else { b != b"." && b != b".." && !b.contains(&b'/') }
}
fn resolve_term_bin(bin: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0);
    if bin.is_empty() || bin.as_bytes().iter().any(u8::is_ascii_control) { return None; }
    if bin.contains('/') {
        let p = Path::new(bin);
        return (is_safe_abs_path(p.as_os_str()) && is_exec(p)).then(|| p.to_path_buf());
    }
    if matches!(bin, "." | "..") || bin.starts_with('-') { return None; }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var).find_map(|d| is_safe_abs_path(d.as_os_str()).then(|| d.join(bin)).filter(|c| is_exec(c)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_terminal_command_with_refresh(
    argv_res: Result<Vec<String>, SystemOpsError>,
    ok_msg: &str,
    err_prefix: &str,
    invalid_msg: &str,
    cmd_lbl: Option<&gtk4::Label>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    locale: UiLocale,
) {
    let Ok(argv) = argv_res else {
        if let Some(lbl) = cmd_lbl {
            lbl.set_text(invalid_msg);
        }
        coord.toast(invalid_msg);
        return;
    };
    if argv.is_empty() || argv[0].is_empty() {
        return;
    }

    let ok_owned = ok_msg.to_string();
    let err_owned = err_prefix.to_string();
    let lbl_weak = cmd_lbl.map(|l| l.downgrade());
    let rt_done = runtime.clone();
    let coord_done = coord.clone();
    let shared_done = shared.clone();
    let hooks_done = hooks.clone();

    let (tx, rx) = tokio::sync::oneshot::channel::<Option<i32>>();
    let coord_spawn = coord.clone();
    let ok_spawn = ok_owned.clone();
    let err_spawn = err_owned.clone();
    let lbl_spawn = lbl_weak.clone();

    // Fork/exec the terminal emulator off the GTK main thread, then wait for exit to refresh
    // Studio state and surface non-zero exit status honestly.
    coord.spawn_scoped(
        runtime,
        async move {
            tokio::task::spawn_blocking(move || {
                let bin = resolve_term_bin(&argv[0])
                    .ok_or_else(|| "terminal executable not found in absolute PATH".to_string())?;
                let mut cmd = std::process::Command::new(bin);
                cmd.args(&argv[1..])
                    .env_clear()
                    .env("PATH", SANITIZED_TERM_PATH)
                    .env("LC_ALL", "C")
                    .env("NO_COLOR", "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                for key in ["HOME", "XDG_RUNTIME_DIR", "NIRI_SOCKET"] {
                    if let Some(v) = std::env::var_os(key).filter(|v| is_safe_abs_path(v)) { cmd.env(key, v); }
                }
                if let Some(v) = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_env_value(v)) {
                    cmd.env("DBUS_SESSION_BUS_ADDRESS", v);
                }
                if let Some(v) = std::env::var_os("WAYLAND_DISPLAY").filter(|v| is_safe_wayland_display(v)) {
                    cmd.env("WAYLAND_DISPLAY", v);
                }
                let mut child = cmd.spawn().map_err(|e| e.to_string())?;
                let _ = std::thread::Builder::new()
                    .name("niridesk-term-wait".to_string())
                    .spawn(move || {
                        let code = child.wait().ok().and_then(|s| s.code());
                        let _ = tx.send(code);
                    });
                Ok::<(), String>(())
            })
            .await
            .map_err(|e| e.to_string())?
        },
        move |res| match res {
            Ok(()) => {
                if let Some(lbl) = lbl_spawn.as_ref().and_then(|w| w.upgrade()) {
                    lbl.set_text(&ok_spawn);
                }
                coord_spawn.toast(&ok_spawn);

                let coord_exit = coord_done.clone();
                let rt_exit = rt_done.clone();
                let shared_exit = shared_done.clone();
                let hooks_exit = hooks_done.clone();
                let lbl_exit = lbl_weak.clone();
                coord_done.spawn_scoped(
                    &rt_done,
                    async move { rx.await.ok().flatten() },
                    move |exit_code| {
                        if let Some(code) = exit_code
                            && code != 0
                        {
                            let warn = match locale {
                                UiLocale::ZhCn => {
                                    format!("外部终端命令已结束，返回退出码 {code}；正在重新同步状态。")
                                }
                                UiLocale::EnUs => {
                                    format!("Terminal session exited with code {code}; refreshing package state.")
                                }
                            };
                            if let Some(lbl) = lbl_exit.as_ref().and_then(|w| w.upgrade()) {
                                lbl.set_text(&warn);
                            }
                            coord_exit.toast(&warn);
                        }
                        sync_after_package_mutation(
                            &rt_exit,
                            &coord_exit,
                            &shared_exit,
                            &hooks_exit,
                            locale,
                            false,
                        );
                    },
                );
            }
            Err(err) => {
                let err_disp = sanitize_single_line(&err, 160);
                let msg = match locale {
                    UiLocale::ZhCn => format!("{err_spawn}：{err_disp}"),
                    UiLocale::EnUs => format!("{err_spawn}: {err_disp}"),
                };
                if let Some(lbl) = lbl_spawn.as_ref().and_then(|w| w.upgrade()) {
                    lbl.set_text(&msg);
                }
                hooks_done.trigger_deprecated_migration();
                coord_spawn.toast(&msg);
            }
        },
    );
}
