//! Verify first-run replacement against a stateful fake Stage and a
//! headless wallpaper daemon. The test files are synthetic, with no
//! graphics, audio devices, account media or external daemons involved.

use super::super::build_current_thread_rt;
use super::*;

#[derive(Default)]
pub(super) struct Backdrop {
    hidden: bool,
    image: Option<String>,
    checked_clears: usize,
}

impl Backdrop {
    /// Remember if the same connection checked ownership before a clear.
    pub(super) fn update(&mut self, req: &StageRequest, ping: &mut bool) -> (bool, Option<String>) {
        match req {
            StageRequest::Ping => *ping = true,
            StageRequest::RetireDefaultWallpaper if !self.hidden && self.image.is_none() => {
                self.checked_clears += usize::from(std::mem::take(ping));
                self.hidden = true;
                self.image = None;
            }
            StageRequest::RetireWallpaperImage { path } if self.image.as_ref() == Some(path) => {
                self.hidden = true;
                self.image = None;
            }
            StageRequest::LoadWallpaper { path, .. } => {
                self.image = Some(path.clone());
                self.hidden = false;
            }
            _ => {}
        }
        (!self.hidden, self.image.clone())
    }
}

async fn full(dir: &TempTestDir) -> (WallpaperBackendController, MockStageServer) {
    let socket = dir.path().join("stage.sock");
    let server = MockStageServer::start_with_role(&socket, StageRole::Full, false).await;
    let mut ctrl = WallpaperBackendController::new(
        dir.path().join("wallpaper.json"),
        WallpaperStateFile::default(),
    );
    ctrl.set_stage_socket_path(&socket);
    ctrl.set_stage_binary_override(Some(None));
    ctrl.set_stage_desired_role(StageRole::Full);
    ctrl.set_wallpaperd_socket_path(dir.path().join("video.sock"));
    ctrl.ensure_stage_rail_started("left").await.unwrap();
    assert!(ctrl.is_stage_rail_active() && !ctrl.is_using_stage());
    (ctrl, server)
}

fn check_commands(server: &MockStageServer, count: usize) {
    let commands = server.requests();
    assert_eq!(
        commands
            .iter()
            .filter(|req| matches!(req, StageRequest::RetireDefaultWallpaper))
            .count(),
        count
    );
    assert_eq!(server.backdrop.lock().unwrap().checked_clears, count);
    assert!(!commands.iter().any(|req| {
        matches!(
            req,
            StageRequest::Shutdown
                | StageRequest::ClearWallpaper
                | StageRequest::RetireWallpaperImage { .. }
                | StageRequest::LoadWallpaper { .. }
        )
    }));
}

#[test]
fn gtk_retires_the_first_default_but_leaves_hidden_or_untracked_stage_alone() {
    build_current_thread_rt().block_on(async {
        let dir = TempTestDir::new("gtk-default");
        let (mut ctrl, server) = full(&dir).await;
        ctrl.stop_external_renderer().await;
        check_commands(&server, 0);
        let svg = dir.path().join("fixture.svg");
        fs::write(&svg, b"<svg/>").unwrap();
        let item = make_test_item("fixture", WallpaperKind::Image, &svg, Some(svg.clone()));
        assert!(matches!(
            ctrl.apply_wallpaper(&item, None, None).await.unwrap(),
            WallpaperRenderAction::NativeGtkCrossfade { .. }
        ));
        assert!(ctrl.is_stage_rail_active());
        assert!(server.backdrop.lock().unwrap().hidden);
        // Re-selecting an unsupported image must not reveal or re-clear
        // the underlying Stage. An attached user's media also wins.
        ctrl.apply_wallpaper(&item, None, None).await.unwrap();
        {
            let mut bg = server.backdrop.lock().unwrap();
            bg.hidden = false;
            bg.image = Some("untracked.png".to_string());
        }
        let previous = ctrl.state().clone();
        assert!(matches!(
            ctrl.apply_wallpaper(&item, None, None).await,
            Err(super::super::super::WallpaperError::RendererBusy)
        ));
        let png = dir.path().join("new.png");
        fs::write(&png, b"test").unwrap();
        let img = make_test_item("new", WallpaperKind::Image, &png, None);
        assert!(matches!(
            ctrl.apply_wallpaper(&img, None, None).await,
            Err(super::super::super::WallpaperError::RendererBusy)
        ));
        assert_eq!(ctrl.state(), &previous);
        assert_eq!(
            server.backdrop.lock().unwrap().image.as_deref(),
            Some("untracked.png")
        );
        check_commands(&server, 1);
        ctrl.shutdown_on_exit().await;
        server.stop();
    });
}

#[test]
fn only_an_accepted_first_video_load_retires_the_default() {
    build_current_thread_rt().block_on(async {
        let dir = TempTestDir::new("video-default");
        let (mut ctrl, server) = full(&dir).await;
        let video = niridesk_wallpaperd::HeadlessDaemonHarness::start_managed(
            dir.path().join("video.sock"),
        )
        .await
        .unwrap();
        let path = dir.path().join("fixture.mp4");
        let item = make_test_item("fixture", WallpaperKind::Video, &path, None);
        let before = ctrl.state().clone();
        assert!(ctrl.apply_wallpaper(&item, None, None).await.is_err());
        assert_eq!(ctrl.state(), &before);
        assert!(!server.backdrop.lock().unwrap().hidden);
        check_commands(&server, 0);

        fs::write(&path, b"synthetic media").unwrap();
        assert!(matches!(
            ctrl.apply_wallpaper(&item, None, None).await.unwrap(),
            WallpaperRenderAction::NativeWallpaperd { .. }
        ));
        assert!(ctrl.is_stage_rail_active() && ctrl.is_using_wallpaperd());
        assert!(server.backdrop.lock().unwrap().hidden);
        ctrl.apply_wallpaper(&item, None, None).await.unwrap();
        check_commands(&server, 1);
        ctrl.shutdown_on_exit().await;
        video.stop().await;
        server.stop();
    });
}

#[test]
fn rejected_video_without_a_preview_preserves_default_stage_image_gtk_and_live_media() {
    build_current_thread_rt().block_on(async {
        let dir = TempTestDir::new("rejected-video");
        let (mut ctrl, server) = full(&dir).await;
        let mut video = None;

        // A regular file can still be declined during the renderer load
        // (this control character is not valid on the wire).
        let invalid = dir.path().join("rejected\nclip.mp4");
        fs::write(&invalid, b"fixture").unwrap();
        let rejected = make_test_item("invalid", WallpaperKind::Video, &invalid, None);
        let state_file = dir.path().join("wallpaper.json");

        for source in ["default", "scene.png", "image.svg", "active.mp4"] {
            if source == "active.mp4" {
                video = Some(
                    niridesk_wallpaperd::HeadlessDaemonHarness::start_managed(
                        dir.path().join("video.sock"),
                    )
                    .await
                    .unwrap(),
                );
            }
            if source != "default" {
                let path = dir.path().join(source);
                fs::write(&path, b"fixture").unwrap();
                let kind = if source.ends_with(".mp4") {
                    WallpaperKind::Video
                } else {
                    WallpaperKind::Image
                };
                let item = make_test_item("active", kind, &path, None);
                ctrl.apply_wallpaper(&item, None, None).await.unwrap();
            }
            let selection = ctrl.state().clone();
            let persisted = fs::read(&state_file).ok();
            let active = (ctrl.is_using_stage(), ctrl.is_using_wallpaperd());
            let hidden = server.backdrop.lock().unwrap().hidden;
            let requests = || {
                server
                    .requests()
                    .into_iter()
                    .filter(|r| {
                        matches!(
                            r,
                            StageRequest::ClearWallpaper
                                | StageRequest::Shutdown
                                | StageRequest::LoadWallpaper { .. }
                        )
                    })
                    .count()
            };
            let before = requests();
            assert!(ctrl.apply_wallpaper(&rejected, None, None).await.is_err());
            assert_eq!(ctrl.state(), &selection);
            assert_eq!(fs::read(&state_file).ok(), persisted);
            assert_eq!((ctrl.is_using_stage(), ctrl.is_using_wallpaperd()), active);
            assert_eq!(server.backdrop.lock().unwrap().hidden, hidden);
            assert_eq!(requests(), before);
        }
        ctrl.shutdown_on_exit().await;
        video.unwrap().stop().await;
        server.stop();
    });
}

#[test]
fn gtk_must_be_prepared_before_retirement_but_a_stage_image_gets_first_refusal() {
    build_current_thread_rt().block_on(async {
        let dir = TempTestDir::new("gtk-before-retire");
        let (mut ctrl, server) = full(&dir).await;
        let original = ctrl.state().clone();
        let image = dir.path().join("fixture.svg");
        fs::write(&image, b"broken").unwrap();
        let item = make_test_item("broken", WallpaperKind::Image, &image, Some(image.clone()));
        let result = ctrl
            .apply_with_image_preparation(&item, None, None, None, async |path| {
                assert_eq!(path, image);
                Err(super::super::super::WallpaperError::RendererRejected)
            })
            .await;
        assert!(matches!(
            result,
            Err(super::super::super::WallpaperError::RendererRejected)
        ));
        assert_eq!(ctrl.state(), &original);
        assert!(!server.backdrop.lock().unwrap().hidden);
        check_commands(&server, 0);

        let supported = dir.path().join("native.webp");
        fs::write(&supported, b"synthetic Stage image").unwrap();
        let item = make_test_item(
            "native",
            WallpaperKind::Image,
            &supported,
            Some(supported.clone()),
        );
        let result = ctrl
            .apply_with_image_preparation(&item, None, None, None, async |_| {
                panic!("GTK must not gate a native Stage load")
            })
            .await;
        assert!(matches!(
            result,
            Ok(WallpaperRenderAction::NativeStage { .. })
        ));
        assert_eq!(
            server.backdrop.lock().unwrap().image.as_ref(),
            supported.to_str().map(str::to_owned).as_ref()
        );
        ctrl.shutdown_on_exit().await;
        server.stop();
    });
}
