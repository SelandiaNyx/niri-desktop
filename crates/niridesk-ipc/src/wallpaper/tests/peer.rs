//! Exercise peer checks and subscription deadlines against private sockets.
//! No renderer, desktop, external service or live configuration is involved.

use std::io;
use std::process::Command;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::time::timeout;

use super::{SocketWorkspace, sample_daemon_status};
use crate::renderer::RendererPeer;
use crate::wallpaper::{IpcError, IpcRequest, IpcResponse, WallpaperdClient};

#[tokio::test]
async fn peer_change_rejects_control_and_subscribe_before_any_request_bytes() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("peer.sock");
    let socket = UnixListener::bind(&path).unwrap();
    // Hold an exited child until its pidfd can be opened, then reap it.
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    let peer = RendererPeer::child(&child).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(peer.verify(peer.pid()).is_err());
    let client = WallpaperdClient::new(&path).with_peer(peer);
    for request in [IpcRequest::Shutdown, IpcRequest::Subscribe] {
        let res = match request {
            IpcRequest::Subscribe => client.subscribe().await.map(drop),
            _ => client.request(&request).await.map(drop),
        };
        assert!(
            matches!(res, Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::PermissionDenied)
        );
        let (mut stream, _) = socket.accept().await.unwrap();
        assert_eq!(stream.read(&mut [0; 8]).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn fake_process_in_ping_or_status_cannot_claim_a_service() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("peer.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let client = WallpaperdClient::new(path);
    let mut status = sample_daemon_status("synthetic");
    status.pid = std::process::id() + 1;
    let server = tokio::spawn(async move {
        for answer in [
            IpcResponse::Pong {
                pid: status.pid,
                version: String::new(),
            },
            IpcResponse::Status(status),
        ] {
            let (stream, _) = socket.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            reader.read_line(&mut String::new()).await.unwrap();
            let line = format!("{}\n", serde_json::to_string(&answer).unwrap());
            reader.get_mut().write_all(line.as_bytes()).await.unwrap();
        }
    });
    for request in [IpcRequest::Ping, IpcRequest::Status] {
        assert!(matches!(
            client.request(&request).await,
            Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::PermissionDenied
        ));
    }
    server.await.unwrap();
}

#[tokio::test]
async fn subscribe_deadline_covers_the_ack_and_partial_events_but_allows_idle() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("peer.sock");
    let socket = UnixListener::bind(&path).unwrap();
    let client = WallpaperdClient::new(&path).with_timeout(Duration::from_millis(120));
    // A server ignoring Subscribe must not retain the caller forever.
    assert!(matches!(
        client.subscribe().await,
        Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::TimedOut
    ));
    drop(socket.accept().await.unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = socket.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut String::new()).await.unwrap();
        reader
            .get_mut()
            .write_all(b"{\"status\":\"subscribed\"}\n")
            .await
            .unwrap();
        reader.into_inner()
    });
    let mut subscriber = client.subscribe().await.unwrap();
    let mut stream = server.await.unwrap();
    assert!(
        timeout(Duration::from_millis(180), subscriber.next_event())
            .await
            .is_err()
    );
    stream.write_all(b"{").await.unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(2), subscriber.next_event()).await.unwrap(),
        Err(IpcError::Io(err)) if err.kind() == io::ErrorKind::TimedOut
    ));
}
