//! Binding-to-startup lifetime checks for the two Tokio transports. Each test
//! uses a fresh private socket directory and an actual replacement listener.

use super::bind_unix_listener;
use crate::wallpaper::{
    IncomingIpcCommand, IpcError, IpcRequest, WallpaperEvent, WallpaperdClient,
    bind_private_socket, run_ipc_server,
};
use crate::{DaemonResponse, spawn_ipc_server_with_shutdown};
use niridesk_fs::sockets::SocketWorkspace;
use std::fs;
use std::io;
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch};

#[tokio::test]
async fn shell_does_not_adopt_a_substitute_before_startup() -> io::Result<()> {
    let dir = SocketWorkspace::new()?;
    let path = dir.join("one");
    let original = bind_unix_listener(&path).await.unwrap();
    fs::rename(&path, dir.join("old"))?;
    let _replacement = UnixListener::bind(&path)?;
    let (events, _) = broadcast::channel(1);
    let handle = spawn_ipc_server_with_shutdown(original, Some(&path), events, |_| async {
        DaemonResponse::Ack {
            message: String::new(),
        }
    });
    handle.shutdown().await;
    let _client = UnixStream::connect(&path).await?;
    Ok(())
}

#[tokio::test]
async fn shell_never_infers_ownership_from_an_unrelated_path() -> io::Result<()> {
    let dir = SocketWorkspace::new()?;
    let path = dir.join("sibling");
    let original = bind_unix_listener(dir.join("one")).await.unwrap();
    let _sibling = UnixListener::bind(&path)?;
    let (events, _) = broadcast::channel(1);
    let handle = spawn_ipc_server_with_shutdown(original, Some(&path), events, |_| async {
        DaemonResponse::Ack {
            message: String::new(),
        }
    });
    drop(handle);
    let _client = UnixStream::connect(&path).await?;
    Ok(())
}

#[tokio::test]
async fn wallpaper_does_not_adopt_a_substitute_before_first_poll() -> io::Result<()> {
    let dir = SocketWorkspace::new()?;
    let path = dir.join("wall");
    let original = bind_private_socket(&path).await.unwrap();
    fs::rename(&path, dir.join("old"))?;
    let _replacement = UnixListener::bind(&path)?;
    let (tx, _) = mpsc::channel(1);
    let (events, _) = broadcast::channel(1);
    let (stop, shutdown) = watch::channel(false);
    stop.send(true).unwrap();
    let task = run_ipc_server(original, path.clone(), tx, events, shutdown, None);
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap();
    let _client = UnixStream::connect(&path).await?;
    Ok(())
}

#[tokio::test]
async fn wallpaper_honors_an_initial_shutdown_value() -> io::Result<()> {
    let dir = SocketWorkspace::new()?;
    let path = dir.join("wall");
    let original = bind_private_socket(&path).await.unwrap();
    let (tx, _) = mpsc::channel(1);
    let (events, _) = broadcast::channel(1);
    let (_stop, shutdown) = watch::channel(true);
    let task = run_ipc_server(original, path.clone(), tx, events, shutdown, None);
    tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .unwrap();
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn saturated_queue_refuses_commands_but_preserves_control_and_shutdown() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("queue");
    let listener = bind_private_socket(&path).await.unwrap();
    let (tx, mut backlog) = mpsc::channel(1);
    let (reply_tx, _rx) = tokio::sync::oneshot::channel();
    tx.try_send(IncomingIpcCommand {
        request: IpcRequest::Status,
        caller: None,
        reply_tx,
    })
    .unwrap();
    let (events, _) = broadcast::channel(1);
    let (stop, shutdown) = watch::channel(false);
    let server = tokio::spawn(run_ipc_server(
        listener,
        path.clone(),
        tx,
        events,
        shutdown,
        None,
    ));
    let client = WallpaperdClient::new(&path).with_timeout(Duration::from_secs(1));
    let err = client.set_paused(true, None).await.unwrap_err();
    assert!(matches!(err, IpcError::DaemonError(message) if message.contains("busy")));
    assert_eq!(client.ping().await.unwrap().0, std::process::id());
    assert!(matches!(
        backlog.try_recv().unwrap().request,
        IpcRequest::Status
    ));
    assert!(
        backlog.is_empty(),
        "a rejected mutation must never run later"
    );
    let mut sub = client.subscribe().await.unwrap();
    // Losing the sole handle used to leave both watch loops spinning.
    drop(stop);
    let close = async {
        assert_eq!(
            sub.next_event().await.unwrap(),
            Some(WallpaperEvent::ShuttingDown)
        );
        server.await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(2), close)
        .await
        .unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn aborting_unmanaged_shell_closes_an_in_flight_rpc() {
    use crate::{DaemonRequest, IpcClient, spawn_ipc_server};

    let dir = SocketWorkspace::new().unwrap();
    let path = dir.join("rpc");
    let listener = bind_unix_listener(&path).await.unwrap();
    let (events, _) = broadcast::channel(1);
    let (started, mut wait) = mpsc::channel(1);
    let server = spawn_ipc_server(listener, events, move |_| {
        let started = started.clone();
        async move {
            started.send(()).await.unwrap();
            std::future::pending::<DaemonResponse>().await
        }
    });
    let mut client = IpcClient::connect(&path).await.unwrap();
    let request = tokio::spawn(async move { client.call(DaemonRequest::Ping).await });
    let cancel = async {
        wait.recv().await.unwrap();
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        assert!(request.await.unwrap().is_err());
    };
    tokio::time::timeout(Duration::from_secs(1), cancel)
        .await
        .unwrap();
}
