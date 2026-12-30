//! Exercise a socket replaced by a different process and a retained pidfd
//! whose original child has exited. Neither condition permits an unbound
//! probe, a handoff, an unsolicited Load or a live property mutation.

use std::process::{Command, Stdio};
use std::time::Duration;

use niridesk_ipc::wallpaper::{ManagedChange, WallpaperLayer};
use tokio::io::AsyncReadExt;
use tokio::net::UnixListener;
use tokio::time::{sleep, timeout};

use super::super::ActiveWallpaperdState;
use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use crate::wallpaper_engine::{
    WallpaperFitMode, WallpaperKind, WallpaperStateFile, instance::RendererInstance,
    tests::make_test_item,
};

#[tokio::test]
async fn a_foreign_listener_and_a_dead_pidfd_never_receive_recovery_or_control_bytes() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("managed.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let mut cmd = Command::new("/usr/bin/sleep");
    cmd.env_clear()
        .arg("8")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let original = RendererInstance::launch(&mut cmd).unwrap();
    let peer = original.peer();
    let pid = peer.pid();
    let mut session = WallpaperdSession::new();
    session.set_socket_path(&path);
    session.instance = Some(RendererInstance::attached(peer.clone()));
    let known = ManagedState::initial(pid)
        .advance(ManagedChange::Begin)
        .unwrap()
        .advance(ManagedChange::Display)
        .unwrap()
        .advance(ManagedChange::Commit)
        .unwrap();
    session.managed = Some(known);
    let installed = known.installed.unwrap();
    let item = make_test_item(
        "mirror",
        WallpaperKind::Video,
        &dir.path().join("clip.mp4"),
        None,
    );
    session.set_active(ActiveWallpaperdState {
        pid,
        binding: Some(Binding::new(installed, Vec::new(), None)),
        item_key: item.canonical_key.clone(),
        video_path: item.media_path.clone(),
        output_name: None,
        effective_mode: WallpaperFitMode::Auto,
        layer: WallpaperLayer::Background,
        backdrop_fallback: None,
        last_eof_advance_attempt: None,
        paused: false,
    });
    let change = OutputChange {
        installation: Arc::clone(&session.installation),
        pid,
        installed,
        independent: false,
        targets: vec![ManagedOutput {
            global: 3,
            name: "new".into(),
            logical: [640, 480],
            physical: [640, 480],
            scale_120: 120,
        }],
    };
    let settings = WallpaperStateFile::default();
    let mut other = change.clone();
    other.installation = Arc::new(());
    assert_ne!(change, other);
    assert!(other.bound_state(&session).is_err());
    assert_eq!(change.bound_state(&session).unwrap(), known);
    assert!(session.output_refresh(&["new".into()]).await.is_err());
    assert!(
        session
            .reapply_mirror(&change, &item, &settings, false, false, false)
            .await
            .is_err()
    );
    session.apply_pause_state(true).await;
    session.sync_audio(true, 0).await;
    assert!(!session.is_paused());
    for _ in 0..4 {
        timeout(Duration::from_secs(1), async {
            let (mut stream, _) = socket.accept().await.unwrap();
            assert_eq!(stream.read(&mut [0; 8]).await.unwrap(), 0);
        })
        .await
        .unwrap();
    }
    drop(original);
    timeout(Duration::from_secs(2), async {
        while !peer.exited() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(change.bound_state(&session).is_err());
    assert!(session.output_refresh(&["new".into()]).await.is_err());
    assert!(
        session
            .reapply_mirror(&change, &item, &settings, false, false, false)
            .await
            .is_err()
    );
    session.apply_pause_state(true).await;
    session.sync_audio(true, 0).await;
    assert!(!session.is_paused());
    assert!(
        timeout(Duration::from_millis(50), socket.accept())
            .await
            .is_err()
    );
    assert!(path.exists() && session.is_active());
}
