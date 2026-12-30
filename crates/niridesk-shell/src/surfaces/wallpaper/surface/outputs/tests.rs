//! Verify real GDK mappings when a private layer-shell display is supplied.
//! Reconciliation, suspension and DPMS recovery use the same live monitors,
//! without changing any display configuration or persisting preferences.

use std::time::{Duration, Instant};

use super::*;
use crate::state::ShellModel;

fn until(check: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !check() && Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(check());
}

fn wait_for_frames(surface: &WallpaperSurface) {
    let count = Rc::new(Cell::new(0));
    for window in surface.windows() {
        let count = Rc::clone(&count);
        let once = Cell::new(false);
        window.add_tick_callback(move |window, _| {
            if window.width() > 0 && window.height() > 0 && once.replace(true) {
                count.set(count.get() + 1);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
    until(|| count.get() == surface.windows().count());
}

fn assert_windows(surface: &WallpaperSurface, monitors: &[gdk4::Monitor]) {
    let windows: Vec<_> = surface.windows().collect();
    assert_eq!(windows.len(), monitors.len());
    for monitor in monitors {
        assert_eq!(
            windows
                .iter()
                .filter(|window| window.monitor().as_ref() == Some(monitor))
                .count(),
            1
        );
    }
    for mirror in &surface.outputs.mirrors {
        assert_eq!(
            mirror.canvas.stack.visible_child_name(),
            surface.stack.visible_child_name()
        );
        assert_eq!(mirror.canvas.pic_a.paintable(), surface.pic_a.paintable());
        assert_eq!(mirror.canvas.pic_b.paintable(), surface.pic_b.paintable());
        assert_eq!(mirror.canvas.window.title(), surface.window.title());
    }
}

#[test]
fn shared_paintables_and_individual_layers_survive_reorder_suspend_and_reconnect() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.OutputTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = niridesk_sys::StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, niridesk_sys::UserDesktopState::default());
        let mut surface = WallpaperSurface::new(&app, &model);
        if !layer_shell_supported() {
            assert_eq!(surface.windows().count(), 1);
            surface.window.destroy();
            return;
        }
        let mut monitors = valid_monitors(&WidgetExt::display(&surface.window));
        assert!(!monitors.is_empty());
        surface.show_outputs();
        until(|| surface.windows().all(|win| win.is_mapped()));
        wait_for_frames(&surface);
        assert_windows(&surface, &monitors);
        let primary = surface.outputs.primary.clone();
        monitors.reverse();
        surface.reconcile_outputs(monitors.clone());
        assert_eq!(surface.outputs.primary, primary);
        surface.set_locale(UiLocale::EnUs);
        surface.apply_wallpaper(None, &model.theme, true);
        assert_windows(&surface, &monitors);

        if monitors.len() > 1 {
            let old_output = monitors.pop().unwrap();
            surface.reconcile_outputs(monitors.clone());
            surface.show_outputs();
            until(|| !surface.outputs.rebinding.get() && surface.window.is_mapped());
            wait_for_frames(&surface);
            assert_windows(&surface, &monitors);
            monitors.push(old_output);
            surface.reconcile_outputs(monitors.clone());
            surface.show_outputs();
            until(|| surface.windows().all(|win| win.is_mapped()));
            assert_windows(&surface, &monitors);
        }
        surface.set_renderer_active(true);
        surface.suspend_for_external();
        surface.sync_outputs();
        surface.show_outputs();
        until(|| surface.windows().all(|win| !win.is_visible()));
        assert!(!surface.has_active_paintable());
        assert_windows(&surface, &monitors);

        if monitors.len() > 1 {
            let old_output = monitors.remove(0);
            surface.reconcile_outputs(monitors.clone());
            until(|| !surface.outputs.rebinding.get());
            assert_windows(&surface, &monitors);
            assert_ne!(surface.outputs.primary.as_ref(), Some(&old_output));
            monitors.push(old_output);
        }
        surface.reconcile_outputs(Vec::new());
        assert!(surface.outputs.mirrors.is_empty());
        surface.reconcile_outputs(monitors.clone());
        assert_windows(&surface, &monitors);
        assert!(surface.windows().all(|win| !win.is_visible()));
        surface.set_renderer_active(false);
        surface.apply_wallpaper(None, &model.theme, false);
        surface.show_outputs();
        until(|| surface.windows().all(|win| win.is_mapped()));
        wait_for_frames(&surface);
        assert_windows(&surface, &monitors);
        eprintln!("WALLPAPER_OUTPUTS_VERIFIED {}", monitors.len());

        surface.suspend_for_external();
        until(|| surface.windows().all(|win| !win.is_visible()));
        surface.outputs.mirrors.clear();
        surface.window.destroy();
        until(|| app.windows().is_empty());
    });
}
