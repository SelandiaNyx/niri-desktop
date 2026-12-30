//! GTK ownership across a verified default handoff, monitor changes and
//! renderer loss. A memory store and local channels stand in for the backend.
//! No renderer, compositor control, account service or real media is used.

use super::*;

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
        for outcome in [Some(false), Some(true), None] {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            let mut slot = Some(tx);
            let immediate = ipc_dispatch::handle_ipc_call(
                &coord,
                DaemonRequest::WallpaperSet {
                    path: "/media/fixture.mp4".into(),
                },
                &mut slot,
            );
            assert!(immediate.is_none() && slot.is_none());
            assert!(matches!(
                rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
            let (request, worker) = loop {
                if let BackendCommand::WallpaperApplyPath {
                    request,
                    reply: Some(worker),
                    ..
                } = commands.try_recv().unwrap()
                {
                    break (request, worker);
                }
            };
            if let Some(accepted) = outcome {
                worker.send(accepted).unwrap();
            } else {
                drop(worker);
            }
            let result = glib::MainContext::default().block_on(rx).unwrap();
            match outcome {
                Some(true) => assert!(
                    matches!(result,DaemonResponse::Ack{message} if message=="wallpaper_accepted")
                ),
                Some(false) => assert!(
                    matches!(result,DaemonResponse::Error{message,..} if message=="wallpaper_rejected")
                ),
                None => assert!(
                    matches!(result,DaemonResponse::Error{message,..} if message=="wallpaper_unconfirmed")
                ),
            }
            assert_eq!(
                coord.borrow_mut().wallpaper.finish_request(request),
                Some(false)
            );
        }
        eprintln!("WALLPAPER_REPLY_VERIFIED");
        // A failed selection must not remap GTK, cancel the incumbent's
        // handoff or publish the proposed path. Even identical requests
        // get distinct lifetimes.
        let mut request = || {
            event(UiEvent::SetWallpaper("fixture.mp4".into()));
            while let Ok(command) = commands.try_recv() {
                if let BackendCommand::WallpaperApplyPath { request, .. } = command {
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
            success: false,
        });
        assert!(coord.borrow_mut().wallpaper.finish_request(older).is_none());
        event(UiEvent::WallpaperRequestFinished {
            request: newer,
            success: false,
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
            success: false,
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
        coord.borrow_mut().wallpaper.suspend_for_external();
        eprintln!("DEFAULT_BACKDROP_VERIFIED");
    });
}
