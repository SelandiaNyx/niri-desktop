//! Widget lifetime and width for the lighting subtab. Only build a read-only
//! Studio and inject connection problems. Never discover or access hardware.

use super::*;
use niridesk_ipc::StudioTab;

#[test]
fn brightness_card_preview_and_missing_tools_have_no_live_controls() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::DisplayInput,
            );
            let (rt, initial) = StudioRuntime::initialize_fast(true).unwrap();
            let card = super::super::build_lighting_color_card(&rt, &initial, &coord, loc);
            let weak = card.downgrade();
            let list = build_list();
            card.append(&list);
            let scan = button(tr(loc, "检测", "Check"));
            let hint = gtk4::Label::new(None);
            let panel = Rc::new(Panel {
                rt,
                coord,
                loc,
                list: list.downgrade(),
                refresh: scan.downgrade(),
                shortcut: hint.downgrade(),
                epoch: Cell::new(0),
                active: Cell::new(0),
                selecting: Cell::new(false),
                undo: RefCell::default(),
            });
            panel.scan();
            assert!(list.first_child().is_none());
            for issue in [
                BrightnessError::MissingTool,
                BrightnessError::Permission,
                BrightnessError::Unverified,
            ] {
                panel.unavailable(&list, &"A".repeat(256), issue);
            }
            panel.shortcut_result("Display", false);
            assert!(!hint.text().is_empty());
            assert!(!hint.text().contains("Display"));
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Brightness {loc:?} width {width}");
            assert!(width <= 728);
            let weak_panel = Rc::downgrade(&panel);
            drop(panel);
            drop(list);
            drop(card);
            assert!(weak.upgrade().is_none());
            assert!(weak_panel.upgrade().is_none());
        }
    });
}
