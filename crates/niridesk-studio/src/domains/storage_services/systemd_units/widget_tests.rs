//! Unmapped widget test using synthetic rows. No service manager is contacted.
//! Exercise the embedded constructor, both locales, read-only controls and teardown.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{ServiceCatalog, ServiceEntry, SystemdServiceInfo};

use super::super::timers_panel;
use super::build_systemd_units_card;
use super::catalog::{Inventory, Source};
use super::units_card::attach;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

fn buttons(widget: &gtk4::Widget, found: &mut Vec<gtk4::Button>) {
    if let Some(button) = widget.downcast_ref::<gtk4::Button>() {
        found.push(button.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        buttons(&widget, found);
    }
}

#[test]
fn package_panel_and_cards_use_read_only_rows_with_bounded_width() {
    crate::run_on_adw_test_thread(|| {
        let overlay = libadwaita::ToastOverlay::new();
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(overlay, host.clone(), StudioTab::StorageServices);
        let (runtime, _initial) = StudioRuntime::initialize_fast(true).unwrap();
        let logs: super::super::LogJumpFn = Rc::new(|_, _| panic!("unmapped rows must not jump"));
        for locale in UiLocale::ALL {
            let names = vec![
                ("demo.service".to_owned(), true),
                ("other.service".to_owned(), false),
            ];
            let panel = super::units_card::package_panel(
                &runtime,
                &coord,
                locale,
                Source::Preview {
                    name: "demo".into(),
                    units: names,
                },
            );
            let services = build_systemd_units_card(&runtime, &coord, &logs, locale);
            let timers = timers_panel::build_timers_panel_card(&runtime, &coord, &logs, locale);
            for widget in [&panel, &services, &timers] {
                assert!(widget.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            }
            for (compact, timer) in [(true, false), (false, false), (true, true)] {
                let body = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                body.append(&actions);
                let id = format!(
                    "{}.{}",
                    "x".repeat(119),
                    if timer { "timer" } else { "service" }
                );
                let schedules = if timer {
                    vec![super::catalog::sample_schedule(
                        &id,
                        &format!("{}.service", "y".repeat(200)),
                        niridesk_sys::TimerScope::User,
                    )]
                } else {
                    vec![]
                };
                let source = if compact {
                    Source::Preview {
                        name: "demo".into(),
                        units: [("demo.service".into(), false), (id.clone(), true)].into(),
                    }
                } else {
                    Source::Services
                };
                let view = attach(
                    &runtime,
                    &coord,
                    locale,
                    source.clone(),
                    (!compact).then(|| logs.clone()),
                    &actions,
                    &body,
                );
                let item = ServiceEntry {
                    service: SystemdServiceInfo {
                        unit: id,
                        user_scope: true,
                        load_state: "loaded".into(),
                        active_state: "active".into(),
                        sub_state: "running".into(),
                        description: "long description ".repeat(60),
                    },
                    enablement: Some("enabled".into()),
                };
                let catalog = ServiceCatalog {
                    entries: vec![item; 42],
                    runtime_available: true,
                    files_available: true,
                    last_install_change: None,
                };
                *view.inventory.borrow_mut() =
                    Inventory::build(catalog, &source, true, Some(schedules), locale);
                view.render();
                let mut controls = Vec::new();
                buttons(body.upcast_ref(), &mut controls);
                assert!(!controls.iter().any(|button| matches!(
                    button.label().as_deref(),
                    Some("立即执行" | "Run now")
                )));
                let label =
                    super::copy::action_label(niridesk_sys::SystemdUnitAction::Stop, locale);
                let matching: Vec<_> = controls
                    .iter()
                    .filter(|b| b.label().as_deref() == Some(label))
                    .collect();
                assert_eq!(matching.len(), super::catalog::PAGE_SIZE);
                assert!(matching.into_iter().all(|button| !button.is_sensitive()));
                let width = body.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(
                    width <= if compact { 400 } else { 728 },
                    "service content minimum width {width}"
                );
                eprintln!(
                    "service controls rendered in {locale:?}, compact {compact}, timer {timer}, minimum width {width}"
                );
                let weak = Rc::downgrade(&view);
                drop(controls);
                drop(view);
                drop(body);
                assert!(weak.upgrade().is_none());
            }
        }
    });
}
