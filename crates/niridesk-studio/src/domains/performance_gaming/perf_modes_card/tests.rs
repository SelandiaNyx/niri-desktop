//! Localized widget and policy checks. The card remains detached from a
//! display surface. No desktop IPC, power service or hardware is required.

use super::*;
use niridesk_ipc::{PerformanceSettings, PerformanceUndo, PowerProfile, PowerStatus, StudioTab};

fn fixture() -> PerformanceReview {
    let saved = PerformanceSettings {
        mode: PerfMode::Balanced,
        auto_enabled: false,
    };
    PerformanceReview {
        revision: [1; 32],
        saved,
        power: Some(PowerStatus {
            active: PowerProfile::Balanced,
            balanced: true,
            saver: true,
            performance: false,
            held_elsewhere: false,
            degraded: None,
        }),
        temporary_game: false,
        undo: Some(PerformanceUndo {
            saved,
            restore_power: None,
        }),
    }
}

#[test]
fn performance_policy_copy_explains_live_and_saved_boundaries() {
    for loc in UiLocale::ALL {
        let mut review = fixture();
        for active in [false, true] {
            review.saved.auto_enabled = active;
            for power in [None, fixture().power] {
                review.power = power;
                let status = copy::status(loc, review);
                assert!(status.contains(PerfMode::Balanced.label(loc)));
                assert_eq!(
                    niridesk_design::contains_cjk(&status),
                    loc == UiLocale::ZhCn
                );
            }
        }
        for power in [None, Some(PowerProfile::Saver)] {
            let mut undo = review.undo.unwrap();
            undo.restore_power = power;
            let text = copy::undo(loc, undo);
            assert_eq!(niridesk_design::contains_cjk(&text), loc == UiLocale::ZhCn);
            if power.is_none() {
                assert!(text.contains(tr(loc, "仅恢复保存的偏好", "Only saved preferences")));
            }
        }
    }
}

#[test]
fn performance_policy_widgets_require_a_review_and_protect_conflicts() {
    crate::run_on_adw_test_thread(|| {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            StudioTab::PerformanceGaming,
        );
        let (mut runtime, initial) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                runtime.read_only_mode = readonly;
                let hero = gtk4::Label::new(None);
                let (root, panel) = assemble(&runtime, &initial, &coord, &hero, loc);
                let sw = panel.auto.upgrade().unwrap();
                let undo = panel.undo.upgrade().unwrap();
                assert!(!sw.is_sensitive() && !undo.is_sensitive());
                panel.show(fixture());
                assert_eq!(undo.is_sensitive(), !readonly);
                for (mode, weak) in &panel.buttons {
                    let button = weak.upgrade().unwrap();
                    assert_eq!(
                        button.is_sensitive(),
                        !readonly && matches!(mode, PerfMode::Balanced | PerfMode::Eco)
                    );
                    button.emit_clicked();
                    assert!(!panel.busy.get());
                }
                let mut reviewed = fixture();
                reviewed.saved.auto_enabled = true;
                reviewed.power.as_mut().unwrap().held_elsewhere = true;
                panel.show(reviewed);
                assert!(sw.is_active());
                assert_eq!(sw.is_sensitive(), !readonly);
                assert!(
                    panel
                        .buttons
                        .iter()
                        .all(|(_, w)| !w.upgrade().unwrap().is_sensitive())
                );
                let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Performance policy {loc:?} width {width}");
                assert!(width <= 728);
                panel.protect();
                assert!(panel.review.get().is_none());
                assert!(!sw.is_sensitive() && !undo.is_sensitive());
                let weak = Rc::downgrade(&panel);
                drop(root);
                drop(panel);
                assert!(weak.upgrade().is_none());
            }
        }
    })
}
