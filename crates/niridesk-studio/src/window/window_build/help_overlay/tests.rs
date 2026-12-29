//! Window-local guards for the GTK 4.24 Wayland tooltip workaround.
use super::*;

#[test]
fn exact_runtime_and_backend_guard() {
    for micro in 0..=2 {
        assert!(affected((4, 24, micro), "GdkWaylandDisplay"));
    }
    for version in [(4, 12, 0), (4, 22, 2), (4, 24, 3), (4, 26, 0), (5, 24, 0)] {
        assert!(!affected(version, "GdkWaylandDisplay"));
    }
    for display in ["GdkBroadwayDisplay", "GdkX11Display", ""] {
        assert!(!affected((4, 24, 2), display));
    }
}

// This uses GTK's actual RUN_LAST class handler. Returning false without
// stopping emission would make the first assertion after hover fail.
fn native_query(widget: &impl IsA<gtk4::Widget>) -> bool {
    let tooltip = glib::Object::new::<gtk4::Tooltip>();
    widget.emit_by_name::<bool>("query-tooltip", &[&0_i32, &0_i32, &false, &tooltip])
}

fn drain() {
    let context = glib::MainContext::default();
    for _ in 0..128 {
        if !context.iteration(false) {
            break;
        }
    }
}

#[test]
fn changing_page_under_pointer_preserves_help_and_releases_widgets() {
    crate::run_on_adw_test_thread(|| {
        // This fixture maps test windows only on an isolated Broadway display.
        let Some(display) = gdk4::Display::default() else {
            return;
        };
        if display.type_().name() != "GdkBroadwayDisplay" {
            return;
        }
        let window = gtk4::Window::builder()
            .default_width(400)
            .default_height(240)
            .build();
        let host = gtk4::Overlay::new();
        window.set_child(Some(&host));
        let stack = gtk4::Stack::new();
        host.set_child(Some(&stack));
        let first = gtk4::Button::with_label("First");
        first.set_tooltip_text(Some("First help"));
        let second = gtk4::Button::with_label("Second");
        second.set_tooltip_text(Some("Second help"));
        second.set_sensitive(false);
        stack.add_child(&first);
        stack.add_child(&second);
        window.present();
        drain();
        host.allocate(400, 240, -1, None);
        let min = host.measure(gtk4::Orientation::Horizontal, -1).0;
        install(&window, &host);
        assert_eq!(host.last_child().unwrap(), stack);
        assert!(native_query(&first));

        // Exercise the workaround explicitly despite the production version gate.
        let state = Help::attach(&window, &host);
        let hint = state.label.upgrade().unwrap();
        assert!(!hint.can_target());
        assert!(!hint.is_focusable());
        assert_eq!(hint.accessible_role(), gtk4::AccessibleRole::Presentation);
        state.hover(200., 100.);
        assert!(!native_query(&first));
        assert!(native_query(&second));
        assert!(first.has_tooltip());
        assert_eq!(first.tooltip_text().as_deref(), Some("First help"));
        state.retarget(true);
        assert!(hint.is_visible());
        assert_eq!(hint.text(), "First help");
        assert_eq!(hint.valign(), gtk4::Align::End);
        let dynamic = "<b>语言变更</b>".repeat(90);
        first.set_tooltip_text(Some(&dynamic));
        assert!(!native_query(&first));
        state.retarget(true);
        assert!(hint.text().starts_with("<b>语言变更</b>"));
        assert!(hint.text().chars().count() <= 1024);
        assert_eq!(host.measure(gtk4::Orientation::Horizontal, -1).0, min);

        stack.set_visible_child(&second);
        host.allocate(400, 240, -1, None);
        drain();
        assert!(native_query(&first));
        assert!(!native_query(&second));
        state.retarget(true);
        assert_eq!(hint.text(), "Second help");
        state.leave();
        assert!(!hint.is_visible());
        assert!(native_query(&second));
        assert!(state.delay.take().is_none());
        assert!(state.repick.take().is_none());
        assert!(state.hovered.borrow().is_empty());
        state.present(&host, second.upcast_ref(), 200., true);
        assert!(hint.is_visible());
        assert_eq!(hint.valign(), gtk4::Align::Start);

        state.hover(200., 100.);
        state.queue_repick();
        window.set_visible(false);
        assert!(state.hovered.borrow().is_empty());
        assert!(state.delay.take().is_none());
        assert!(state.repick.take().is_none());
        window.destroy();
        let weak = Rc::downgrade(&state);
        drop(state);
        drop((host, window, stack, hint, first, second));
        drain();
        assert!(weak.upgrade().is_none());
        eprintln!("Broadway exercised tooltip interception, replacement and unmap");
    });
}
