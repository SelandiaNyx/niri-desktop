//! Read-only previews and generation tests. No manager, container, socket,
//! real user environment or live application list is requested.

use super::{
    AppControlShared, DomainSyncHooks, Field, Issue, Kind, Reason, Stage, Ticket,
    build_containers_card, copy,
};
use crate::{
    domains::{DomainCoordinator, app_controls::LaunchTools},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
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
            let card = build_containers_card(&runtime, &initial, &coord, &hub, &hooks, loc);
            assert!(hooks.refresh_live_containers_ui.borrow().is_none());
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "minimum width {width}");
            let weak = card.downgrade();
            drop(card);
            assert!(weak.upgrade().is_none());
            eprintln!("CONTAINER_PREVIEW_GTK_COMPLETED");
        }
    });
}

#[test]
fn leaving_the_card_invalidates_read_review_and_open_confirmations_but_not_apply() {
    for stage in [Stage::Idle, Stage::Reading, Stage::Reviewing] {
        let live = Ticket(12, stage);
        let hidden = live.hide();
        assert!(live != hidden);
        assert!(hidden.1 == Stage::Idle);
        assert!(hidden.next(Stage::Reading) != live);
    }
    let apply = Ticket(14, Stage::Applying);
    assert!(apply.hide() == apply);
}

#[test]
fn confirmations_and_protection_reasons_never_mix_languages() {
    for loc in UiLocale::ALL {
        let check = |s: &str| assert_eq!(validate_single_language_copy(loc, s), Ok(()), "{s}");
        for kind in Kind::ALL {
            check(copy::description(kind, loc));
            let start = copy::impact(kind, Field::Runtime, true, loc);
            assert!(start.contains(copy::stop_limit(kind, loc)));
            assert!(
                !copy::impact(kind, Field::Startup, false, loc)
                    .contains(copy::stop_limit(kind, loc))
            );
            for field in Field::ALL {
                for on in [true, false] {
                    check(&copy::impact(kind, field, on, loc));
                    check(copy::action(field, on, false, loc));
                }
            }
        }
        for reason in [
            Reason::Missing,
            Reason::Unavailable,
            Reason::Invalid,
            Reason::External,
            Reason::Changed,
            Reason::Busy,
            Reason::Alternative,
            Reason::Dependent,
            Reason::Socket,
            Reason::Workload,
            Reason::UnknownWorkload,
        ] {
            check(copy::issue(reason.into(), loc));
        }
        for problem in [
            Issue::Cancelled,
            Issue::Denied,
            Issue::Linked,
            Issue::Skipped,
            Issue::Unverified,
        ] {
            check(copy::issue(problem, loc));
        }
    }
}
