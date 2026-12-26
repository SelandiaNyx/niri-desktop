//! Offscreen `WidgetPaintable` + GSK `render_texture` PNG capture and multi-domain
//! screenshot audit sequencer.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gdk4::prelude::*;
use gtk4::gsk::prelude::*;
use libadwaita::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};

use super::nav_history::{STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, StudioShell};
use crate::runtime::StudioRuntime;

type ScreenshotStep = (&'static str, Box<dyn Fn(&StudioShell, &StudioRuntime)>);

pub fn try_capture_window_to_png(
    window: &libadwaita::ApplicationWindow,
    paintable: &gtk4::WidgetPaintable,
    output_path: &Path,
) -> Result<Option<(i32, i32)>, String> {
    let width = window.width().max(STUDIO_WINDOW_WIDTH);
    let height = window.height().max(STUDIO_WINDOW_HEIGHT);

    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));

    let Some(node) = snapshot.to_node() else {
        window.queue_draw();
        return Ok(None);
    };

    let viewport = gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);

    let texture = if let Some(native_renderer) = window.renderer() {
        native_renderer.render_texture(&node, Some(&viewport))
    } else {
        let cairo_renderer = gtk4::gsk::CairoRenderer::new();
        cairo_renderer
            .realize(gdk4::Surface::NONE)
            .map_err(|e| format!("CairoRenderer realize failed: {e}"))?;
        let tex = cairo_renderer.render_texture(&node, Some(&viewport));
        cairo_renderer.unrealize();
        tex
    };

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    texture
        .save_to_png(output_path)
        .map_err(|e| format!("save_to_png failed: {e}"))?;

    Ok(Some((texture.width(), texture.height())))
}

/// Run the automated `--render-screenshots <dir>` showcase pipeline across the Home overview and
/// all 10 domains in both `UiLocale::ZhCn` (pure Chinese) and `UiLocale::EnUs` (pure English),
/// then quit cleanly.
pub fn schedule_screenshot_capture_sequence(
    app: &libadwaita::Application,
    shell: &StudioShell,
    runtime: &StudioRuntime,
    out_dir: PathBuf,
) {
    shell
        .window
        .set_size_request(STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT);
    shell.window.set_resizable(false);
    // Disable both outer and inner sub-tab stack crossfade transitions during screenshot capture
    // so rapid sequential sub-tab shots never capture mid-fade ghosting.
    {
        let mut cfg = runtime.theme_state.borrow_mut();
        cfg.reduced_motion = true;
        cfg.recompute();
    }
    let snap = runtime.theme_state.borrow().clone();
    shell.coord.set_reduced_motion(true);
    shell.coord.notify_theme_changed(&snap);
    shell
        .stack
        .set_transition_type(gtk4::StackTransitionType::None);

    let paintable = gtk4::WidgetPaintable::new(Some(&shell.window));

    let steps: Vec<ScreenshotStep> = vec![
        (
            "studio-00-home-zh.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Home);
            }),
        ),
        (
            "studio-01-appearance-zh.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Appearance);
            }),
        ),
        (
            "studio-02-appearance-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::Appearance);
            }),
        ),
        (
            "studio-03-wallpapers-workshop.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::Wallpapers);
            }),
        ),
        (
            "studio-04-display-input.png",
            Box::new(|s, _| s.switch_tab(StudioTab::DisplayInput)),
        ),
        (
            "studio-05-audio-capture.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-master");
            }),
        ),
        (
            "studio-05b-audio-mixer.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-input-quantum");
            }),
        ),
        (
            "studio-05c-audio-capture-rec.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("capture-center");
            }),
        ),
        (
            "studio-05d-audio-ocr-colors.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("capture-ocr-swatches");
            }),
        ),
        (
            "studio-05e-audio-devices-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::AudioCapture);
                s.coord.reveal_card_subtab_silent("audio-master");
            }),
        ),
        (
            "studio-06-network-remote.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::ZhCn);
                s.switch_tab(StudioTab::NetworkRemote);
            }),
        ),
        (
            "studio-07-performance-gaming.png",
            Box::new(|s, _| s.switch_tab(StudioTab::PerformanceGaming)),
        ),
        (
            "studio-08-storage-services.png",
            Box::new(|s, _| s.switch_tab(StudioTab::StorageServices)),
        ),
        (
            "studio-09-packages-security.png",
            Box::new(|s, _| s.switch_tab(StudioTab::PackagesSecurity)),
        ),
        (
            "studio-10-notifications-keybinds.png",
            Box::new(|s, _| s.switch_tab(StudioTab::NotificationsKeybinds)),
        ),
        (
            "studio-11-configs-audit-zh.png",
            Box::new(|s, _| s.switch_tab(StudioTab::ConfigsAudit)),
        ),
        (
            "studio-12-configs-audit-en.png",
            Box::new(|s, _| {
                s.set_locale(UiLocale::EnUs);
                s.switch_tab(StudioTab::ConfigsAudit);
            }),
        ),
    ];

    let steps_rc = Rc::new(steps);
    let idx_cell = Rc::new(Cell::new(0_usize));
    let wait_ticks = Rc::new(Cell::new(0_u32));
    // Wait until GTK's `WidgetPaintable::invalidate-contents` fires (or fallback tick budget)
    // after each tab/sub-tab switch so screenshots never capture a stale cached frame.
    let contents_dirty = Rc::new(Cell::new(false));
    {
        let dirty_flag = Rc::clone(&contents_dirty);
        paintable.connect_invalidate_contents(move |_| {
            dirty_flag.set(true);
        });
    }
    let settle_ticks = Rc::new(Cell::new(0_u32));
    let app_c = app.clone();
    let shell_c = shell.clone();
    let rt_c = runtime.clone();
    let startup_sid: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let tick_sid: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let destroyed = Rc::new(Cell::new(false));
    {
        let destroyed_d = Rc::clone(&destroyed);
        let startup_d = Rc::clone(&startup_sid);
        let tick_d = Rc::clone(&tick_sid);
        shell.window.connect_destroy(move |_| {
            destroyed_d.set(true);
            let s_sid = startup_d.borrow_mut().take();
            if let Some(sid) = s_sid {
                sid.remove();
            }
            let t_sid = tick_d.borrow_mut().take();
            if let Some(sid) = t_sid {
                sid.remove();
            }
        });
    }

    let startup_cb = Rc::clone(&startup_sid);
    let tick_cb = Rc::clone(&tick_sid);
    let destroyed_cb = Rc::clone(&destroyed);
    let sid = glib::timeout_add_local_once(Duration::from_millis(320), move || {
        *startup_cb.borrow_mut() = None;
        if destroyed_cb.get() {
            return;
        }
        if let Some((_, prep)) = steps_rc.first() {
            contents_dirty.set(false);
            settle_ticks.set(0);
            prep(&shell_c, &rt_c);
            GtkWindowExt::set_focus(&shell_c.window, gtk4::Widget::NONE);
            shell_c.window.queue_resize();
            shell_c.window.queue_draw();
        }

        let steps_loop = Rc::clone(&steps_rc);
        let idx_loop = Rc::clone(&idx_cell);
        let wait_loop = Rc::clone(&wait_ticks);
        let dirty_loop = Rc::clone(&contents_dirty);
        let settle_loop = Rc::clone(&settle_ticks);
        let app_loop = app_c.clone();
        let shell_loop = shell_c.clone();
        let rt_loop = rt_c.clone();
        let dir_loop = out_dir.clone();
        let paintable_loop = paintable.clone();
        let tick_loop = Rc::clone(&tick_cb);
        let destroyed_loop = Rc::clone(&destroyed_cb);

        let t_sid = glib::timeout_add_local(Duration::from_millis(85), move || {
            if destroyed_loop.get() {
                *tick_loop.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            let cur = idx_loop.get();
            let Some((filename, _)) = steps_loop.get(cur) else {
                // Clear the slot before `window.close()` so a synchronous `destroy` signal
                // cannot call `SourceId::remove()` on the currently firing callback.
                *tick_loop.borrow_mut() = None;
                shell_loop.window.close();
                app_loop.quit();
                return glib::ControlFlow::Break;
            };

            let ticks = settle_loop.get() + 1;
            settle_loop.set(ticks);
            // Wait at least 2 ticks AND either a fresh paintable invalidation or 4 ticks (~340ms)
            // so Stack/locale rebuilds always finish laying out and painting before snapshot.
            if ticks < 2 || (!dirty_loop.get() && ticks < 4) {
                shell_loop.window.queue_draw();
                return glib::ControlFlow::Continue;
            }

            let dst = dir_loop.join(filename);
            match try_capture_window_to_png(&shell_loop.window, &paintable_loop, &dst) {
                Ok(Some((w, h))) => {
                    println!("RENDERED: {} ({w}x{h})", dst.display());
                    wait_loop.set(0);
                    dirty_loop.set(false);
                    settle_loop.set(0);
                }
                Ok(None) => {
                    let tries = wait_loop.get() + 1;
                    wait_loop.set(tries);
                    if tries > 35 {
                        eprintln!("ERROR timeout waiting for RenderNode on {}", dst.display());
                        std::process::exit(1);
                    }
                    return glib::ControlFlow::Continue;
                }
                Err(err) => {
                    eprintln!("ERROR rendering {}: {err}", dst.display());
                    std::process::exit(1);
                }
            }

            let next = cur + 1;
            idx_loop.set(next);
            if let Some((_, next_prep)) = steps_loop.get(next) {
                dirty_loop.set(false);
                settle_loop.set(0);
                next_prep(&shell_loop, &rt_loop);
                GtkWindowExt::set_focus(&shell_loop.window, gtk4::Widget::NONE);
                shell_loop.window.queue_resize();
                shell_loop.window.queue_draw();
                glib::ControlFlow::Continue
            } else {
                // Clear the slot before `window.close()` so a synchronous `destroy` signal
                // cannot call `SourceId::remove()` on the currently firing callback.
                *tick_loop.borrow_mut() = None;
                shell_loop.window.close();
                app_loop.quit();
                glib::ControlFlow::Break
            }
        });
        *tick_cb.borrow_mut() = Some(t_sid);
    });
    *startup_sid.borrow_mut() = Some(sid);
}

