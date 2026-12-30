//! Domain 8 — 5-Sub-Tab App Store, Safe System Upgrade, Installed Software & Port Firewall
//! Workspace (`StudioTab::PackagesSecurity`):
//! - Sub-tab `"store"` (`app_store.rs`): Curated Everyday GUI App Store (`"pkg-app-store"`)
//! - Sub-tab `"repo"` (`aur_onboarding/` + `repo_upgrade/` + `deprecated_migration/`):
//!   AUR Helper Onboarding & Behavior Configurator (`"pkg-aur-onboarding"`), One-Click Snapper +
//!   `pacman -Syu` Upgrade & Live Arch/AUR Search (`"pkg-repo-search"`), Deprecated / Orphaned /
//!   Out-of-Date Foreign Package Migration (`"pkg-deprecated-migration"`), Package Summary &
//!   Maintenance (`"pkg-inventory"`), and Arch Mirrorlist Speed Benchmarker + Regional Presets
//!   (`"pkg-mirrorlist"`, registered via `register_card_alongside` `"pkg-repo-search"`).
//! - Sub-tab `"installed"` (`installed_autostart.rs` + `flatpak_sandbox.rs`): Unified Desktop
//!   Apps, XDG Autostart, Per-App GPU/CPU Controls & All Installed Arch Packages (`"pkg-browser"`)
//!   + Flatseal-Style Flatpak Apps & Visual Sandbox Permissions (`"pkg-flatpak-sandbox"`)
//! - Sub-tab `"firewall"` (`firewall_ports.rs`): Host Firewall Toggle & Security Shield
//!   (`"pkg-security"`) + Live Listening Ports & Visual Firewall Rules (`"pkg-ports-rules"`)
//! - Sub-tab `"containers"` (`containers.rs`): `Docker` / `Podman` / `Waydroid` / `Libvirt`
//!   Polkit Runtime Controls (`"pkg-containers"`) + Live Containers & Waydroid Apps Launcher
//!   (`"pkg-live-containers"`)
//!
//! - **Does NOT own**: `domains/mod.rs`, `search_jump.rs`, `window.rs`, or `niridesk-sys`.
//! - **Fault isolation & safety**: Each sub-tab owns its own `gtk4::ScrolledWindow` created via
//!   `create_subtab_scroller()` and registers every card through `coord.register_card_in_subtab`
//!   (or `register_card_alongside` for `"pkg-mirrorlist"`). Initial heavy probes (`pacman`,
//!   autostart, CPU fallback, firewall detection) run off the GTK main thread, and cross-card
//!   sync hooks clear themselves on `connect_destroy` so detached tabs never leak.

mod app_store;
mod application_hub;
mod aur_onboarding;
mod catalog_sync;
mod containers;
pub(in crate::domains) use containers::wire_waydroid_launch;
mod deprecated_migration;
mod firewall_ports;
mod firmware_trust_ui;
mod flatpak_sandbox;
pub(in crate::domains) use application_hub::ApplicationHub;
mod installed_autostart;
mod package_actions;
pub(in crate::domains) use package_actions::review_install;
mod passkey_vault;
mod repo_upgrade;
mod search_rows;
mod shared;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::probe_curated_app_store;

use self::app_store::build_app_store_card;
use self::aur_onboarding::build_aur_onboarding_card;
use self::containers::{build_containers_card, build_live_containers_card};
use self::deprecated_migration::build_deprecated_migration_card;
use self::firewall_ports::{build_ports_rules_card, build_security_card};
use self::firmware_trust_ui::build_firmware_trust_card;
use self::flatpak_sandbox::build_flatpak_sandbox_card;
use self::installed_autostart::build_installed_browser_card;
use self::passkey_vault::build_passkey_vault_card;
use self::repo_upgrade::{build_inventory_card, build_repo_search_card};
use self::shared::format_hero_pkg_badge;
use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let hero_badge_txt = format_hero_pkg_badge(initial.arch_packages.installed_count, loc);

    // Build 5 independent ScrolledWindow sub-tab pages inside unified Context Bar frame
    let (store_scroller, store_page) = create_subtab_scroller();
    let (repo_scroller, repo_page) = create_subtab_scroller();
    let (installed_scroller, installed_page) = create_subtab_scroller();
    let (firewall_scroller, firewall_page) = create_subtab_scroller();
    let (containers_scroller, containers_page) = create_subtab_scroller();

    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            "store",
            tr(loc, "精选软件商店", "App Store"),
            "system-software-install-symbolic",
            store_scroller.clone().upcast(),
        ),
        (
            "repo",
            tr(loc, "仓库与滚更", "Repos & Upgrade"),
            "software-update-available-symbolic",
            repo_scroller.clone().upcast(),
        ),
        (
            "installed",
            tr(loc, "已装软件与自启", "Installed & Autostart"),
            "view-app-grid-symbolic",
            installed_scroller.clone().upcast(),
        ),
        (
            "firewall",
            tr(loc, "防火墙与端口", "Firewall & Ports"),
            "security-high-symbolic",
            firewall_scroller.clone().upcast(),
        ),
        (
            "containers",
            tr(loc, "容器与虚拟化", "Containers & Virt"),
            "computer-symbolic",
            containers_scroller.clone().upcast(),
        ),
    ];

    let frame = build_domain_frame(&hero_badge_txt, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;

    let hub = ApplicationHub::attach(runtime, initial, coord, &outer_scroller);
    let shared = hub.shared.clone();
    let hooks = hub.hooks.clone();
    hooks.hero_badge.set(Some(&hero_badge));

    // Sub-tab 1: "store" -> "pkg-app-store"
    let store_card = build_app_store_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-app-store",
        &pane.switch_to,
        "store",
        &store_scroller,
        &store_card,
    );
    store_page.append(&store_card);

    // Sub-tab 2: "repo" -> "pkg-aur-onboarding" -> "pkg-repo-search" -> "pkg-deprecated-migration" -> "pkg-inventory" + "pkg-mirrorlist"
    let aur_onboarding_card = build_aur_onboarding_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-aur-onboarding",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &aur_onboarding_card,
    );
    repo_page.append(&aur_onboarding_card);

    let repo_search_card = build_repo_search_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-repo-search",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &repo_search_card,
    );
    repo_page.append(&repo_search_card);

    let deprecated_migration_card =
        build_deprecated_migration_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-deprecated-migration",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &deprecated_migration_card,
    );
    repo_page.append(&deprecated_migration_card);

    let inv_card = build_inventory_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-inventory",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &inv_card,
    );
    repo_page.append(&inv_card);

    // Sub-tab 3: "installed" -> "pkg-browser" + "pkg-flatpak-sandbox"
    let browser_card = build_installed_browser_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-browser",
        &pane.switch_to,
        "installed",
        &installed_scroller,
        &browser_card,
    );
    installed_page.append(&browser_card);

    let flatpak_card = build_flatpak_sandbox_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-flatpak-sandbox",
        &pane.switch_to,
        "installed",
        &installed_scroller,
        &flatpak_card,
    );
    installed_page.append(&flatpak_card);

    // Sub-tab 4: "firewall" -> "pkg-security" + "pkg-ports-rules"
    let sec_card = build_security_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-security",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &sec_card,
    );
    firewall_page.append(&sec_card);

    let ports_card = build_ports_rules_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-ports-rules",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &ports_card,
    );
    firewall_page.append(&ports_card);

    let passkey_card = build_passkey_vault_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "pkg-passkey-vault",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &passkey_card,
    );
    firewall_page.append(&passkey_card);

    let firmware_card = build_firmware_trust_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "pkg-firmware-trust",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &firmware_card,
    );
    firewall_page.append(&firmware_card);

    // Sub-tab 5: "containers" -> "pkg-containers" + "pkg-live-containers"
    let virt_card = build_containers_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-containers",
        &pane.switch_to,
        "containers",
        &containers_scroller,
        &virt_card,
    );
    containers_page.append(&virt_card);

    let live_virt_card = build_live_containers_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-live-containers",
        &pane.switch_to,
        "containers",
        &containers_scroller,
        &live_virt_card,
    );
    containers_page.append(&live_virt_card);

    // Only the software view needs the curated catalog. Launch and login
    // controls remain available independently of this optional probe.
    if !shared.curated_loaded.get() {
        let ticket = shared.scans.current();
        coord.spawn_scoped(
            runtime,
            async move { tokio::task::spawn_blocking(probe_curated_app_store).await },
            move |result| {
                if shared.scans.current() == ticket {
                    if let Ok(entries) = result {
                        *shared.curated_entries.borrow_mut() = entries;
                    }
                    shared.curated_loaded.set(true);
                    hooks.trigger_store();
                }
            },
        );
    }

    outer_scroller
}

#[cfg(test)]
mod tests;
