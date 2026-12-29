//! Solar scheduler race and application checks. The GTK fixture owns an ephemeral
//! coordinator and uses memory storage and disconnected backends exclusively.

use super::*;
use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_ipc::{DaemonEvent, RailStyle};
use niridesk_sys::{BrightnessBackend, BrightnessController, StateStore, UserDesktopState};
use tokio::sync::{broadcast, mpsc};

use crate::backend::BackendHandle;
use crate::daemon::ThemeUpdateParams;
use crate::state::{ShellModel, UiEvent};

#[test]
fn atomic_editor_replacing_schedule_with_equal_mtime_is_observed() {
    use std::os::unix::fs::DirBuilderExt;
    let path = std::env::temp_dir().join(format!("nd-solar-same-time-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let file = path.join("day-night-schedule.json");
    let mut state = DayNightSchedulerState::default();
    let morning = DayNightSchedule::FixedClock {
        day_start_min: 420,
        night_start_min: 1140,
    };
    niridesk_design::save_day_night_schedule(&file, &morning).unwrap();
    let stamp = fs::metadata(&file).unwrap().modified().unwrap();
    assert!(state.sync_from_disk(&file));
    let later = DayNightSchedule::FixedClock {
        day_start_min: 490,
        night_start_min: 1140,
    };
    niridesk_design::save_day_night_schedule(&file, &later).unwrap();
    fs::File::open(&file).unwrap().set_modified(stamp).unwrap();
    assert!(state.sync_from_disk(&file));
    assert_eq!(state.schedule(), later);
    fs::remove_dir_all(&path).unwrap();
}

#[test]
fn disk_completion_does_not_erase_a_newer_manual_override() {
    let mut state = DayNightSchedulerState::default();
    state.set_schedule(DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    });
    let disk = state.clone();
    state.record_manual_polarity_change(12 * 60, 120, true);
    state.install_file_facts(disk);
    assert_eq!(state.evaluate(12 * 60, 120, true), None);
    assert_eq!(state.override_latched_window(), Some(ColorMode::Light));
    assert_eq!(state.evaluate(21 * 60, 120, false), Some(true));
    assert_eq!(state.override_latched_window(), None);
}

#[test]
fn nested_solar_guards_restore_manual_tracking() {
    assert!(!APPLYING_SOLAR_TICK.with(Cell::get));
    {
        let _outer = ApplyingSolarTickGuard::enter();
        drop(ApplyingSolarTickGuard::enter());
        assert!(APPLYING_SOLAR_TICK.with(Cell::get));
    }
    assert!(!APPLYING_SOLAR_TICK.with(Cell::get));
}

#[test]
fn solar_transition_applies_css_and_retains_geometry_contract() {
    crate::run_on_gtk_test_thread(|| {
        // gtk4-layer-shell's global probe asserts on Broadway and X11.
        // The real layer placement check runs inside a nested Wayland test.
        if !crate::init_gtk_test_display()
            || !gdk4::Display::default().is_some_and(|d| d.type_().name() == "GdkWaylandDisplay")
        {
            return;
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = runtime.enter();
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.UnitSolar")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let mut model = ShellModel::new(
            true,
            StateStore::open_in_memory().unwrap(),
            UserDesktopState::default(),
        );
        model.snapshot.rail_visible = false;
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        let target = !coord.borrow().model.snapshot.dark_mode;
        apply_solar_target_dark(&Rc::downgrade(&coord), target);
        let mut guard = coord.borrow_mut();
        assert_eq!(guard.model.snapshot.dark_mode, target);
        assert!(guard.css_apply_timer.is_some());
        assert_ne!(guard.applied_display_css_provider, guard.css_provider);
        let _ = remove_source_if_live(&mut guard.css_apply_timer);
        guard.flush_deferred_theme_housekeeping_sync();
        assert_eq!(guard.applied_display_css_provider, guard.css_provider);

        // Check the reparent, a telemetry-only change and an idempotent request.
        // Neither branch may rebuild CSS or undo the applied solar transition.
        let provider = guard.css_provider.clone();
        for (style, telemetry) in [
            (RailStyle::UnifiedSpine, false),
            (RailStyle::FloatingIslands, true),
            (RailStyle::FloatingIslands, false),
            (RailStyle::FloatingIslands, false),
        ] {
            guard
                .apply_theme_and_settings_live(ThemeUpdateParams {
                    rail_style: Some(style),
                    rail_show_telemetry: Some(telemetry),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(guard.model.snapshot.dark_mode, target);
            assert_eq!(guard.rail.rail_style(), style);
            assert_eq!(
                guard
                    .rail
                    .island_should_be_visible("niridesk-rail-telemetry"),
                telemetry
            );
            assert_eq!(guard.css_provider, provider);
            assert_eq!(guard.applied_display_css_provider, provider);
            assert!(guard.css_apply_timer.is_none());
        }
        eprintln!("SHELL_SOLAR_GTK_COMPLETED");
    });
}
