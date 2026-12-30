//! Static fallback requests must decode before modifying the controller.
//! Isolated files and missing private sockets prevent touching a live session.

use std::fs;

use gdk4::prelude::*;
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use niridesk_sys::{WallpaperBackendController, WallpaperKind, WallpaperStateFile};

use super::super::helpers::resolve_wallpaper_item_from_disk;
use super::*;

fn sample_png() -> Vec<u8> {
    let bytes = glib::Bytes::from_static(&[20, 70, 130, 255]);
    gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
        .save_to_png_bytes()
        .as_ref()
        .to_vec()
}

#[tokio::test]
async fn decode_precedes_persistence_and_delivery_never_reopens_the_path() {
    let dir = SocketWorkspace::new().unwrap();
    let (send, mut events) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &send);
    let state_file = dir.path().join("state.json");
    let image = dir.path().join("sample.png");
    worker.controller = WallpaperBackendController::new(&state_file, WallpaperStateFile::default());
    worker.controller.set_stage_enabled(false);
    worker
        .controller
        .set_wallpaperd_socket_path(dir.path().join("absent.sock"));

    let reviewed = worker.controller.read_preferences().await.unwrap();
    worker.controller.adopt_preferences(reviewed).unwrap();
    let valid = sample_png();
    fs::write(&image, &valid).unwrap();
    let item = resolve_wallpaper_item_from_disk(image.to_str().unwrap(), worker.controller.state())
        .unwrap();
    let presented = worker.apply_checked(&item, None, None, None).await.unwrap();
    // Image preparation and replays never author a choice. Only the
    // explicit acknowledgement path may publish this selection.
    assert!(!state_file.exists());
    worker.controller.persist_selection().await.unwrap();
    let previous = worker.controller.state().clone();
    let saved = fs::read(&state_file).unwrap();
    fs::remove_file(&image).unwrap();
    presented.publish(&send);
    assert_eq!(worker.image_budget.available_permits(), 0);
    let UiEvent::WallpaperPrepared {
        image_path,
        texture,
        credit,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!("missing prepared texture");
    };
    assert_eq!(image_path, image);
    assert_eq!((texture.width(), texture.height()), (1, 1));
    fs::write(&image, &valid).unwrap();
    assert!(matches!(
        worker.apply_checked(&item, None, None, None).await,
        Err(WallpaperError::RendererUnconfirmed)
    ));
    drop(credit);
    assert_eq!(worker.image_budget.available_permits(), 1);
    // A valid old image in the GTK path cache cannot legitimize a new
    // broken file with the same name, or its use as a scene preview.
    fs::write(&image, &valid[..valid.len() - 12]).unwrap();
    for kind in [
        WallpaperKind::Image,
        WallpaperKind::Scene,
        WallpaperKind::Web,
    ] {
        let mut candidate = item.clone();
        candidate.kind = kind;
        assert!(matches!(
            worker.apply_checked(&candidate, None, None, None).await,
            Err(WallpaperError::RendererRejected)
        ));
        assert_eq!(worker.controller.state(), &previous);
        assert_eq!(fs::read(&state_file).unwrap(), saved);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn reject_invalid_size_and_truncated_data_before_delivering_pixels() {
    let dir = SocketWorkspace::new().unwrap();
    let image = dir.path().join("candidate.png");
    let budget = Arc::new(Semaphore::new(1));
    let mut huge = sample_png();
    huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
    huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
    for bytes in [huge, vec![0xff, 0xd8, 0xfe, 0x20], b"not an image".to_vec()] {
        fs::write(&image, bytes).unwrap();
        assert!(matches!(
            prepare(image.clone(), Arc::clone(&budget)).await,
            Err(WallpaperError::RendererRejected)
        ));
        assert_eq!(budget.available_permits(), 1);
    }
    let file = fs::File::create(&image).unwrap();
    file.set_len(64 * 1024 * 1024 + 1).unwrap();
    assert!(matches!(
        prepare(image, budget).await,
        Err(WallpaperError::RendererRejected)
    ));
}
