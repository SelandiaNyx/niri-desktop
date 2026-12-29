//! Detached GTK and pure locale checks. Real driver and helper calls are
//! never reachable. A private display harness checks the completion marker
//! to distinguish a rendered test from the normal headless fallback.

use super::*;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::{
    hardware_control::supply::ChargeState,
    os_convergence::power_endurance::{Battery, Controllers, Diagnostics, Legacy, Policies, Rail},
};

fn fixture() -> Battery {
    Battery {
        name: "Synthetic".repeat(8),
        state: ChargeState::Discharging,
        percent: Some(0),
        watts: Some(0.0),
        cycles: Some(0),
        minutes: None,
        energy_wh: None,
        full_wh: None,
        design_wh: None,
        health_percent: None,
    }
}

#[test]
fn endurance_review_copy_distinguishes_failures_unknowns_and_actual_zero() {
    for loc in UiLocale::ALL {
        let valid = |text: &str| {
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "{loc:?} {text}"
            );
        };
        for issue in [
            Issue::Unavailable,
            Issue::NoHelper,
            Issue::NoSession,
            Issue::InvalidSelection,
            Issue::Changed,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unconfirmed,
        ] {
            valid(copy::problem(loc, issue));
        }
        assert_ne!(
            copy::problem(loc, Issue::Cancelled),
            copy::problem(loc, Issue::Denied)
        );
        for block in [
            Block::Unverified,
            Block::ReadOnly,
            Block::NoAlternative,
            Block::NoRestore,
            Block::Policy(PolicyIssue::Unavailable),
            Block::Policy(PolicyIssue::Ppd),
            Block::Policy(PolicyIssue::Manager("tuned.service")),
        ] {
            valid(copy::problem(loc, Issue::Blocked(block)));
        }
        for rule in [Rule::Missing, Rule::Present, Rule::Unverified] {
            valid(&copy::confirm(loc, rule, false));
            valid(&copy::confirm(loc, rule, true));
        }
        for mode in [
            "quiet",
            "cool",
            "balanced",
            "balanced-performance",
            "low-power",
            "performance",
            "custom",
        ] {
            valid(copy::profile(loc, mode));
        }
        assert_eq!(copy::profile(loc, "new-mode"), "new-mode");
        let mut b = fixture();
        let report = diagnostics::report(loc, &b);
        assert!(report.contains("0.00"));
        assert!(diagnostics::health(loc, &b).contains('0'));
        b.watts = None;
        b.cycles = None;
        assert!(!diagnostics::report(loc, &b).contains('0'));
        assert!(!diagnostics::health(loc, &b).contains('0'));
        let mut policies = Policies::default();
        policies.counts.insert("low".into(), 1);
        policies.counts.insert("high".into(), 2);
        let mixed = diagnostics::policies(loc, &policies);
        assert!(mixed.contains(tr(loc, "混合策略", "Mixed policies")));
        assert!(mixed.contains("high × 2") && mixed.contains("low × 1"));
    }
}

fn report() -> Report {
    let mut diagnostics = Diagnostics {
        legacy: Rule::Present,
        batteries: vec![fixture()],
        ..Default::default()
    };
    diagnostics.rails.push(Rail {
        label: "Synthetic".repeat(25),
        watts: 17.0,
    });
    let controller = |block| Controller {
        slot: "platform-profile-2147483647".into(),
        name: "X".repeat(96),
        current: Some("balanced".into()),
        choices: vec!["balanced".into(), "low-power".into(), "new-mode".into()],
        action: Err(Issue::Blocked(block)),
    };
    let devices = vec![
        controller(Block::Policy(PolicyIssue::Manager("tuned.service"))),
        controller(Block::Policy(PolicyIssue::Ppd)),
    ];
    Report {
        diagnostics,
        controllers: Ok(Controllers {
            devices,
            partial: false,
            legacy: None,
        }),
    }
}

#[test]
fn endurance_review_widgets_default_cancel_and_no_activation_on_passive_open() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::PerformanceGaming,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let mut selections = Vec::new();
            let grid = controls::buttons(
                loc,
                &[
                    "quiet".into(),
                    "custom".into(),
                    "balanced".into(),
                    "X".repeat(64),
                    "performance".into(),
                ],
                "balanced",
                Some("quiet"),
                |_, selection| selections.push(selection),
            );
            assert_eq!(
                selections,
                [
                    Selection::Undo,
                    Selection::Preset("X".repeat(64)),
                    Selection::Preset("performance".into())
                ]
            );
            assert!(grid.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            for undo in [true, false] {
                let dialog = controls::confirmation(
                    loc,
                    Rule::Present,
                    undo,
                    "example · platform-profile-4",
                    "balanced",
                    "quiet",
                );
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                assert_eq!(validate_single_language_copy(loc, &dialog.body()), Ok(()));
                let label = dialog
                    .extra_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap();
                assert!(label.has_css_class("nd-user-content"));
                assert!(label.text().contains("balanced → quiet"));
            }
            for readonly in [true, false] {
                rt.read_only_mode = readonly;
                let (root, panel) = assemble(&rt, &coord, loc);
                assert!(panel.active.borrow().is_none() && panel.rows.first_child().is_none());
                panel.check.upgrade().unwrap().emit_clicked();
                assert!(panel.active.borrow().is_none());
                panel.show(Some(Err(Issue::Unconfirmed)), Ok(report()));
                assert!(
                    panel
                        .status
                        .text()
                        .contains(copy::problem(loc, Issue::Unconfirmed))
                );
                let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Endurance {loc:?} readonly={readonly} width={width}");
                assert!(width <= 728);
                panel.show(
                    None,
                    Ok(Report {
                        diagnostics: Diagnostics::default(),
                        controllers: Ok(Controllers {
                            devices: Vec::new(),
                            partial: false,
                            legacy: Some(Legacy {
                                current: Some("custom".into()),
                                choices: vec!["quiet".into()],
                            }),
                        }),
                    }),
                );
                assert!(panel.rows.first_child().is_some());
                let active = Arc::new(AtomicBool::new(true));
                panel.active.replace(Some(active.clone()));
                let epoch = panel.generation.get();
                panel.clear();
                assert!(!active.load(Ordering::Acquire));
                assert_ne!(epoch, panel.generation.get());
                assert!(panel.active.borrow().is_none() && panel.rows.first_child().is_none());
                let weak = Rc::downgrade(&panel);
                drop(root);
                drop(panel);
                assert!(weak.upgrade().is_none());
            }
            eprintln!("ENDURANCE_REVIEW_GTK_COMPLETED {loc:?}");
        }
    });
}
