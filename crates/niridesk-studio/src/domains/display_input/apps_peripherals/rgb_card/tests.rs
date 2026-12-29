//! Private GTK fixture. Initial data is synthetic and pre-populated to
//! suppress live discovery. No button can send device commands.

use super::*;
use niridesk_ipc::StudioTab;

#[test]
fn peripheral_rgb_private_widget_preview_lifetime() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::DisplayInput,
            );
            let (runtime, mut initial) = StudioRuntime::initialize_fast(true).unwrap();
            initial.hidraw_devices = Some(Vec::new());
            let card = build_hardware_rgb_card(&runtime, &initial, &coord, loc);
            let weak = card.downgrade();
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Peripheral RGB {loc:?} width {width}");
            assert!(width <= 728);
            drop(card);
            assert!(weak.upgrade().is_none());
        }
    });
}
