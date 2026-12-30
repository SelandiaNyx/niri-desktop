//! GTK ownership across a verified default handoff, monitor changes and
//! renderer loss. A memory store and local channels stand in for the backend.
//! No renderer, compositor control, account service or real media is used.

use super::*;
use crate::state::WallpaperChoice;
use niridesk_ipc::WallpaperResult;

#[test]
fn first_run_releases_only_the_confirmed_default_and_recovers_on_stage_exit() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.UnitDefaultBackdrop")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;
        model.snapshot.wallpaper_path = None;
        model.wallpaper_catalog.clear();
        let (cmd_tx, mut commands) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx: mpsc::unbounded_channel().0,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(32);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        let event = |event| handle_ui_event(&coord, event);
        let active = |active| event(UiEvent::StageRailStateChanged { active });
        let ready = || event(UiEvent::StageDefaultBackdropReady);
        let hidden = || {
            // Layer-shell may finish an in-flight frame after the event.
            // Check the actual window as well as the presentation owner.
            let window = coord.borrow().wallpaper.window.clone();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while (window.is_visible() || window.is_mapped()) && std::time::Instant::now() < until {
                if !glib::MainContext::default().iteration(false) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            assert!(!window.is_visible() && !window.is_mapped());
        };
        let is_gtk = || {
            let guard = coord.borrow();
            !guard.wallpaper.renderer_active()
                && guard.wallpaper.window.is_visible()
                && guard.wallpaper.has_active_paintable()
        };

        // Neither a rail alone nor a late acknowledgment is sufficient.
        assert!(is_gtk());
        coord.borrow_mut().stage_rail_active = true;
        ready();
        assert!(is_gtk());
        {
            let mut guard = coord.borrow_mut();
            guard.stage_rail_active = false;
            guard.model.ephemeral = false;
        }
        ready();
        assert!(is_gtk());
        active(true);
        assert!(is_gtk());

        // An intervening file choice, an unavailable original or a fallback
        // with no current path must not disappear under a default frame.
        coord.borrow_mut().model.snapshot.wallpaper_path = Some("sample.png".to_string());
        ready();
        assert!(is_gtk());
        {
            let mut guard = coord.borrow_mut();
            guard.model.snapshot.wallpaper_path = None;
            guard.model.user_state.wallpaper.selection.path = "unavailable".to_string();
        }
        ready();
        assert!(is_gtk());
        {
            let mut guard = coord.borrow_mut();
            guard.model.user_state.wallpaper.selection.path.clear();
            guard.model.user_state.wallpaper.selection.fallback = Some("preview.png".to_string());
        }
        ready();
        assert!(is_gtk());
        coord
            .borrow_mut()
            .model
            .user_state
            .wallpaper
            .selection
            .fallback = None;

        ready();
        assert!(coord.borrow().wallpaper.renderer_active());
        assert!(!coord.borrow().wallpaper.has_active_paintable());
        event(UiEvent::MonitorsChanged);
        {
            let mut guard = coord.borrow_mut();
            guard.procedural_wallpaper_dirty = true;
            guard.flush_procedural_wallpaper_if_dirty();
            assert!(!guard.wallpaper.has_active_paintable());
        }
        hidden();
        // Submitting a path cannot report success before the matching
        // renderer reply. A rejected request and a lost worker are distinct.
        for (call, outcome) in [
            (
                DaemonRequest::WallpaperSet {
                    path: "/media/fixture.mp4".into(),
                },
                Some(WallpaperResult::Failed),
            ),
            (
                DaemonRequest::WallpaperSet {
                    path: "/media/fixture.mp4".into(),
                },
                Some(WallpaperResult::Accepted),
            ),
            (
                DaemonRequest::WallpaperSet {
                    path: "/media/fixture.mp4".into(),
                },
                None,
            ),
            (DaemonRequest::WallpaperCycle, Some(WallpaperResult::Empty)),
            (
                DaemonRequest::WallpaperCycle,
                Some(WallpaperResult::Blocked),
            ),
            (
                DaemonRequest::WallpaperReloadDisplay,
                Some(WallpaperResult::DisplayAccepted),
            ),
            (
                DaemonRequest::WallpaperReloadDisplay,
                Some(WallpaperResult::Preferences),
            ),
            (DaemonRequest::WallpaperReloadDisplay, None),
        ] {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            let mut slot = Some(tx);
            let immediate = ipc_dispatch::handle_ipc_call(&coord, call.clone(), &mut slot);
            assert!(immediate.is_none() && slot.is_none());
            assert!(matches!(
                rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
            let (pending, worker) = loop {
                match commands.try_recv().unwrap() {
                    BackendCommand::WallpaperSelect {
                        choice,
                        request,
                        reply: Some(worker),
                    } => {
                        let cycle = matches!(choice, WallpaperChoice::Next { .. });
                        assert_eq!(cycle, matches!(call, DaemonRequest::WallpaperCycle));
                        break (Some((request, cycle)), worker);
                    }
                    BackendCommand::WallpaperReloadDisplay {
                        reply: Some(worker),
                    } => {
                        assert!(matches!(call, DaemonRequest::WallpaperReloadDisplay));
                        break (None, worker);
                    }
                    _ => {}
                }
            };
            if let Some(result) = outcome {
                worker.send(result).unwrap();
            } else {
                drop(worker);
            }
            let result = glib::MainContext::default().block_on(rx).unwrap();
            assert_eq!(
                result,
                outcome.unwrap_or(WallpaperResult::Unconfirmed).response()
            );
            if let Some((request, announce)) = pending {
                assert_eq!(
                    coord.borrow_mut().wallpaper.finish_request(request),
                    Some(announce)
                );
            }
        }
        eprintln!("WALLPAPER_REPLY_VERIFIED");
        // A failed selection must not remap GTK, cancel the incumbent's
        // handoff or publish the proposed path. Even identical requests
        // get distinct lifetimes.
        let mut request = || {
            event(UiEvent::SetWallpaper("fixture.mp4".into()));
            while let Ok(command) = commands.try_recv() {
                if let BackendCommand::WallpaperSelect { request, .. } = command {
                    return request;
                }
            }
            panic!("missing wallpaper selection command")
        };
        let older = request();
        let newer = request();
        assert_ne!(older, newer);
        event(UiEvent::WallpaperRequestFinished {
            request: older,
            result: WallpaperResult::Failed,
        });
        assert!(coord.borrow_mut().wallpaper.finish_request(older).is_none());
        event(UiEvent::WallpaperRequestFinished {
            request: newer,
            result: WallpaperResult::Blocked,
        });
        assert!(coord.borrow_mut().wallpaper.finish_request(newer).is_none());
        assert!(coord.borrow().model.snapshot.wallpaper_path.is_none());
        assert!(coord.borrow().wallpaper.renderer_active());
        hidden();
        active(false);
        ready();
        assert!(is_gtk());
        // An exit during the handoff cancels any deferred unmap.
        active(true);
        ready();
        active(false);
        assert!(is_gtk());

        // A video renderer can take over with no fallback image while the
        // rail is still alive. Its own exit is the only restore signal.
        active(true);
        ready();
        let media = |external_active| {
            event(UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active,
                fallback_notice: None,
            })
        };
        media(true);
        event(UiEvent::WallpaperVideoPlaying("active.mp4".into()));
        let pending = request();
        event(UiEvent::WallpaperRequestFinished {
            request: pending,
            result: WallpaperResult::Failed,
        });
        assert_eq!(
            coord.borrow().model.snapshot.wallpaper_path.as_deref(),
            Some("active.mp4")
        );
        ready();
        active(false);
        hidden();
        assert!(coord.borrow().wallpaper.renderer_active());
        media(false);
        assert!(is_gtk());
        coord.borrow_mut().model.snapshot.wallpaper_path = None;

        // A stale ready event must not overtake an asynchronous static
        // preview, even with no snapshot path yet.
        let dir = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let missing = dir.path().join("missing.png");
        active(true);
        {
            let mut guard = coord.borrow_mut();
            let theme = guard.model.theme.clone();
            guard
                .wallpaper
                .apply_wallpaper(missing.to_str(), &theme, false);
        }
        ready();
        assert!(is_gtk());
        active(false);
        assert!(is_gtk());
        coord.borrow_mut().model.ephemeral = true;
        let wait_preview = || {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while coord.borrow().wallpaper.request_pending() && std::time::Instant::now() < until {
                if !glib::MainContext::default().iteration(false) {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            assert!(!coord.borrow().wallpaper.request_pending());
        };
        let good = dir.path().join("valid.png");
        let bad = dir.path().join("damaged.png");
        let bytes = glib::Bytes::from_static(&[11, 65, 217, 255]);
        let image = gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4);
        std::fs::write(&good, image.save_to_png_bytes()).unwrap();
        std::fs::write(&bad, b"invalid").unwrap();
        let select =
            |path: &std::path::Path| event(UiEvent::SetWallpaper(path.display().to_string()));
        select(&good);
        select(&bad);
        wait_preview();
        assert!(coord.borrow().model.snapshot.wallpaper_path.is_none());
        select(&good);
        wait_preview();
        assert_eq!(
            coord.borrow().model.snapshot.wallpaper_path.as_deref(),
            good.to_str()
        );
        assert!(!coord.borrow().wallpaper.is_using_procedural());
        select(&bad);
        wait_preview();
        assert_eq!(
            coord.borrow().model.snapshot.wallpaper_path.as_deref(),
            good.to_str()
        );
        assert!(!coord.borrow().wallpaper.is_using_procedural());
        eprintln!("WALLPAPER_PREVIEW_VERIFIED");
        coord.borrow_mut().wallpaper.suspend_for_external();
        eprintln!("DEFAULT_BACKDROP_VERIFIED");
    });
}
