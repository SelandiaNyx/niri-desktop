//! Detached battery review. Long synthetic labels, unknown readings, legacy
//! warnings and callbacks are exercised without opening a real device.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::hardware_control::charge::{Block, Devices, Mode};

fn battery() -> Battery {
    Battery {
        name: "SBS".repeat(20),
        capacity: Some(0),
        start: Some(44),
        end: None,
        mode: Mode::Unknown,
        action: Err(Issue::Blocked(Block::Unverified)),
    }
}

#[test]
fn charge_policy_choices_and_bilingual_states() {
    let items = choices(|selection| match selection {
        Selection::Preset(60) => None,
        Selection::Preset(n) => Some(n),
        Selection::Undo => Some(80),
    });
    assert_eq!(
        items,
        vec![(Selection::Preset(100), 100), (Selection::Undo, 80)]
    );
    assert!(choices(|_| None).is_empty());
    for loc in UiLocale::ALL {
        let check = |line: &str| {
            assert_eq!(
                validate_single_language_copy(loc, line),
                Ok(()),
                "{loc:?} {line}"
            )
        };
        for block in [
            Block::Unsupported,
            Block::LegacyOnly,
            Block::Multiple,
            Block::ReadOnly,
            Block::Unverified,
            Block::OtherMode,
            Block::Inconsistent,
        ] {
            check(copy::problem(loc, Issue::Blocked(block)));
        }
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
            check(copy::problem(loc, issue));
        }
        let details = copy::title(loc, &battery());
        assert!(details.contains("0%"));
        assert!(details.contains(tr(loc, "未知", "Unknown")));
        check(&copy::legacy(loc, &Legacy::Unknown).unwrap());
        for legacy in [false, true] {
            let text = copy::confirm(loc, "CMB0", 75, 80, legacy);
            assert!(text.contains("75% → 80%"));
            for line in text.lines().skip(1).filter(|s| !s.is_empty()) {
                check(line);
            }
        }
    }
}

#[test]
fn charge_policy_widgets_keep_boot_warnings_and_clear_old_reviews() {
    crate::run_on_adw_test_thread(move || {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            niridesk_ipc::StudioTab::PerformanceGaming,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                rt.read_only_mode = readonly;
                let (root, panel) = assemble(&rt, &coord, loc);
                assert!(!panel.status.is_visible() && !panel.legacy.is_visible());
                panel.check.upgrade().unwrap().emit_clicked();
                assert!(!panel.busy.get());
                let policy = Legacy::Rule {
                    name: "CMB0".into(),
                    end: 60,
                };
                panel.show(
                    None,
                    Ok(Report {
                        devices: Err(Issue::Unavailable),
                        legacy: policy.clone(),
                    }),
                );
                assert!(
                    panel
                        .status
                        .text()
                        .contains(copy::problem(loc, Issue::Unavailable))
                );
                assert!(panel.legacy.is_visible() && panel.legacy.text().contains("60%"));
                assert!(!panel.rows.is_visible());
                panel.show(
                    Some(Err(Issue::Unconfirmed)),
                    Ok(Report {
                        devices: Ok(Devices {
                            items: vec![battery()],
                            partial: true,
                        }),
                        legacy: policy,
                    }),
                );
                assert!(panel.rows.first_child().is_some());
                assert!(
                    panel
                        .status
                        .text()
                        .contains(copy::problem(loc, Issue::Unconfirmed))
                );
                let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Charge policy {loc:?} width {width}");
                assert!(width <= 728);
                let review = panel.generation.get();
                panel.busy.set(true);
                panel.clear();
                assert!(panel.busy.get() && review != panel.generation.get());
                assert!(panel.legacy.text().is_empty() && panel.rows.first_child().is_none());
                let weak = Rc::downgrade(&panel);
                drop(root);
                drop(panel);
                assert!(weak.upgrade().is_none());
            }
        }
    })
}
