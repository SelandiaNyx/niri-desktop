//! Detached widgets with synthetic records only. Mapping and generic refresh
//! never read USB or ACPI. Tests deliberately avoid opening a live review.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::hardware_control::usb_autosuspend::{Legacy, Peripheral, Runtime, Value};
use niridesk_sys::os_convergence::AcpiWakeupEntry;

fn device() -> Peripheral {
    Peripheral {
        id: "3-1.2".into(),
        ids: Some((0xabcd, 0x1234)),
        product: "spoofed name".repeat(20),
        manufacturer: "<span>foreign</span>".into(),
        value: Some(Value::Auto),
        runtime: Runtime::Active,
        delay_ms: Some(-1),
        legacy: Legacy::Present,
        action: Err(Issue::NoHelper),
    }
}

#[test]
fn usb_policy_localization_and_confirmations_are_scoped() {
    for loc in UiLocale::ALL {
        let check = |text: &str| {
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "{loc:?} {text}"
            );
        };
        for source in [
            Source::Usb(Field::Control),
            Source::Usb(Field::Wakeup),
            Source::Acpi,
        ] {
            let (title, description, label) = copy::heading(loc, source);
            for line in [title, description, label] {
                check(line);
            }
        }
        for issue in [
            Issue::Unavailable,
            Issue::Unsupported,
            Issue::Unsafe,
            Issue::ReadOnly,
            Issue::NoSession,
            Issue::NoHelper,
            Issue::NoUndo,
            Issue::Changed,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unconfirmed,
        ] {
            check(copy::failure(loc, issue));
        }
        let mut device = device();
        for value in [Value::Auto, Value::On, Value::Enabled, Value::Disabled] {
            let body = copy::confirm(loc, &device, value);
            assert!(!body.contains("spoofed") && !body.contains("span"));
            assert!(body.contains("3-1.2") && body.contains("abcd:1234"));
            for text in body
                .lines()
                .filter(|s| !s.is_empty() && !s.starts_with("USB "))
            {
                check(text);
            }
            for undo in [true, false] {
                check(copy::action(loc, value, undo));
            }
        }
        let blocked = copy::detail(loc, &device, Field::Control, false);
        assert!(blocked.contains(tr(loc, "负延时", "negative delay")));
        device.delay_ms = Some(0);
        device.runtime = Runtime::Suspended;
        let updated = copy::detail(loc, &device, Field::Control, false);
        assert_ne!(blocked, updated);
        assert!(updated.contains(tr(loc, "0 毫秒", "0 ms")));
        device.value = None;
        assert!(copy::detail(loc, &device, Field::Wakeup, false).contains(copy::state(loc, None)));
    }
}

#[test]
fn usb_policy_detached_panels_show_unknown_readonly_and_no_stale_controls() {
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
                for source in [
                    Source::Usb(Field::Control),
                    Source::Usb(Field::Wakeup),
                    Source::Acpi,
                ] {
                    let (root, panel) = assemble(&rt, &coord, loc, source);
                    assert!(panel.results.first_child().is_none());
                    assert!(!panel.status.is_visible() && !panel.busy.get());
                    panel.check.upgrade().unwrap().emit_clicked();
                    assert!(!panel.busy.get());
                    let report = match source {
                        Source::Usb(_) => Data::Usb(Report {
                            devices: vec![device()],
                            partial: true,
                            legacy: Legacy::Present,
                        }),
                        Source::Acpi => Data::Acpi(AcpiWakeupReport {
                            entries: vec![AcpiWakeupEntry {
                                device: "DEV0".into(),
                                s_state: "S3".into(),
                                enabled: None,
                                sysfs_node: "pci:0000:00:14.0".into(),
                            }],
                            available: true,
                            partial: true,
                            legacy: Legacy::Present,
                        }),
                    };
                    panel.show(None, Ok(report));
                    assert!(panel.scroll.is_visible() && panel.status.is_visible());
                    assert_eq!(
                        validate_single_language_copy(loc, &panel.status.text()),
                        Ok(())
                    );
                    let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                    eprintln!("USB policy {loc:?} width {width}");
                    assert!(width <= 728);
                    assert!(panel.results.first_child().is_some());
                    let epoch = panel.generation.get();
                    panel.busy.set(true);
                    panel.clear();
                    assert!(panel.busy.get() && panel.generation.get() != epoch);
                    assert!(panel.results.first_child().is_none() && !panel.scroll.is_visible());
                    panel.show(Some(Err(Issue::Unconfirmed)), Err(Issue::Unavailable));
                    assert!(
                        panel
                            .status
                            .text()
                            .contains(copy::failure(loc, Issue::Unconfirmed))
                    );
                    assert!(!panel.scroll.is_visible());
                    let weak = Rc::downgrade(&panel);
                    drop(panel);
                    drop(root);
                    assert!(weak.upgrade().is_none());
                }
            }
        }
    });
}
