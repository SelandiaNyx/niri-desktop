//! Unmapped previews of both firewall cards. No app scans, host sockets,
//! real system units, session managers or privileged tools are requested.

use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::{build_ports_rules_card, build_security_card};
use crate::{
    domains::{DomainCoordinator, app_controls::LaunchTools},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};
use std::rc::Rc;

#[test]
fn previews_stay_narrow_do_not_install_refresh_hooks_and_release_rows() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::PackagesSecurity,
        );
        let (runtime, initial) = StudioRuntime::initialize_fast(true).unwrap();
        let hub = AppControlShared {
            tools: LaunchTools {
                gamemode: false,
                mangohud: false,
            },
            scans: Rc::default(),
            library: runtime.applications.clone(),
            app_index: runtime.applications.index.clone(),
            installed_pkgs: Rc::default(),
            orphan_pkgs: Rc::default(),
            autostart: Rc::default(),
            cpu_topo: Rc::default(),
            curated_entries: Rc::default(),
            curated_loaded: Rc::default(),
            aur_helper: Rc::default(),
        };
        for loc in UiLocale::ALL {
            let hooks = DomainSyncHooks::new();
            let status = build_security_card(&runtime, &initial, &coord, &hooks, loc);
            let rules = build_ports_rules_card(&runtime, &coord, &hub, &hooks, loc);
            assert!(hooks.refresh_ports_rules.borrow().is_none());
            for card in [status, rules] {
                let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 728, "minimum width {width}");
                let weak = card.downgrade();
                drop(card);
                assert!(weak.upgrade().is_none());
            }
            eprintln!("FIREWALL_PREVIEW_GTK_COMPLETED");
        }
    });
}
