//! Process-bound Stage teardown using only private sockets and short-lived
//! test children. The real desktop session and renderer are never contacted.

use std::io;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::fs_safe::sockets::SocketWorkspace;
use niridesk_ipc::renderer::RendererPeer;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::time::{sleep, timeout};

use super::super::WallpaperError;
use super::super::instance::RendererInstance;
use super::{StageClient, StageSession};

fn short_lived_child() -> RendererInstance {
    let mut cmd = Command::new("/usr/bin/sleep");
    cmd.env_clear()
        .arg("8")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    RendererInstance::launch(&mut cmd).unwrap()
}

async fn assert_exited(peer: &RendererPeer) {
    timeout(Duration::from_secs(2), async {
        while peer.alive() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(peer.verify(peer.pid()).is_err());
}

#[tokio::test]
async fn cancelled_launch_reaps_only_the_child_held_by_its_guard() {
    let first = short_lived_child();
    let mut other = short_lived_child();
    let peer = first.peer();
    assert!(first.owns() && other.owns());
    drop(first);
    assert_exited(&peer).await;
    assert!(other.alive());

    // Merely observing another process never grants teardown rights.
    let mut attached = RendererInstance::attached(other.peer());
    assert!(!attached.owns());
    assert!(!attached.finish().await);
    drop(attached);
    assert!(other.alive());
    assert!(other.finish().await);
    assert_exited(&other.peer()).await;
}

#[tokio::test]
async fn replacement_at_the_same_path_never_receives_shutdown_or_loses_its_socket() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("stage.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let mut session = StageSession::new();
    session.set_socket_path(&path);
    let child = short_lived_child();
    let original = child.peer();
    session.instance = Some(child);
    session.set_socket_path(dir.path().join("wrong.sock"));
    assert_eq!(session.socket_path(), path);

    // The endpoint belongs to this test process. A session expecting its
    // own child must reject both traffic types before writing any bytes.
    assert!(session.client().subscribe().await.is_err());
    session.shutdown(true).await;
    assert_exited(&original).await;
    for _ in 0..2 {
        let (mut stream, _) = timeout(Duration::from_secs(1), socket.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stream.read(&mut [0; 32]).await.unwrap(), 0);
    }
    assert!(path.exists());
    assert!(!session.spawned_by_self());
}

#[tokio::test]
async fn early_exit_and_an_existing_wrong_pong_never_create_ownership() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("stage.sock");
    let mut session = StageSession::new();
    session.set_socket_path(&path);
    session.set_binary_override(Some(Some("/usr/bin/false".into())));
    assert!(session.ensure_running().await.is_err());
    assert!(!session.spawned_by_self());
    assert!(!session.is_rail_active());

    let socket = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = socket.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut String::new()).await.unwrap();
        reader
            .get_mut()
            .write_all(b"{\"type\":\"ok\",\"message\":\"not a pong\"}\n")
            .await
            .unwrap();
    });
    assert!(matches!(
        session.ensure_running().await,
        Err(WallpaperError::RendererBusy)
    ));
    assert!(!session.spawned_by_self());
    assert!(!session.is_rail_active());
    server.await.unwrap();
}

#[tokio::test]
async fn stage_partial_events_time_out_but_a_quiet_subscription_sleeps() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("stage.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = socket.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut String::new()).await.unwrap();
        reader
            .get_mut()
            .write_all(b"{\"type\":\"subscribed\"}\n")
            .await
            .unwrap();
        reader.into_inner()
    });
    let mut subscriber = StageClient::new(&path)
        .with_timeout(Duration::from_millis(120))
        .subscribe()
        .await
        .unwrap();
    let mut stream = server.await.unwrap();
    assert!(
        timeout(Duration::from_millis(190), subscriber.next_event())
            .await
            .is_err()
    );
    stream.write_all(b"{").await.unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(2), subscriber.next_event()).await.unwrap(),
        Err(WallpaperError::Io(err)) if err.kind() == io::ErrorKind::TimedOut
    ));
}

#[tokio::test]
async fn a_lost_image_reply_does_not_authorize_a_second_renderer() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("stage.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        for explicit in [false, true] {
            let (stream, _) = socket.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            reader.read_line(&mut String::new()).await.unwrap();
            if explicit {
                reader
                    .get_mut()
                    .write_all(b"{\"type\":\"error\",\"message\":\"decode\"}\n")
                    .await
                    .unwrap();
            }
        }
    });
    let client = StageClient::new(&path);
    let candidate = dir.path().join("image.png");
    assert!(matches!(
        client.load_wallpaper(&candidate, Default::default()).await,
        Err(WallpaperError::RendererUnconfirmed)
    ));
    assert!(matches!(
        client.load_wallpaper(&candidate, Default::default()).await,
        Err(WallpaperError::RendererRejected)
    ));
    server.await.unwrap();
}
