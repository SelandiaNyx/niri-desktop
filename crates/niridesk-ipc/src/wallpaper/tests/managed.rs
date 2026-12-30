//! Managed requests use authenticated private sockets. An unrelated reply,
//! an unpinned caller or an old protocol must never trigger a legacy write.

use tokio::sync::{broadcast, mpsc, watch};

use super::SocketWorkspace;
use crate::wallpaper::{
    IpcRequest, IpcResponse, ManagedRequest, ManagedState, WallpaperdClient, bind_private_socket,
    run_ipc_server,
};

#[tokio::test]
async fn only_an_exact_managed_reply_from_a_pinned_process_confirms_the_request() {
    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("managed.sock");
    let listener = bind_private_socket(&path).await.unwrap();
    let (send, mut commands) = mpsc::channel(2);
    let (events, _) = broadcast::channel(2);
    let (stop, shutdown) = watch::channel(false);
    let task = tokio::spawn(run_ipc_server(
        listener,
        path.clone(),
        send,
        events,
        shutdown,
        None,
    ));

    let client = WallpaperdClient::new(&path);
    let expected = ManagedState::initial(std::process::id());
    let claim = ManagedRequest::Claim { expected };
    assert!(client.manage(claim.clone()).await.is_err());
    assert!(commands.try_recv().is_err());

    let (peer, _) = client.ping_peer().await.unwrap();
    let bound = client.with_peer(peer);
    let server = tokio::spawn(async move {
        for reply in [
            IpcResponse::Managed { state: expected },
            IpcResponse::Ok {
                message: "queued".into(),
            },
            IpcResponse::Managed {
                state: claim.reply().unwrap(),
            },
        ] {
            let command = commands.recv().await.unwrap();
            assert_eq!(
                command.request,
                IpcRequest::Managed {
                    request: claim.clone()
                }
            );
            // On an older kernel an unavailable caller means a managed
            // daemon must reject this operation. Standalone requests remain
            // supported. The mock here verifies transport and response only.
            if let Some(peer) = command.caller {
                assert!(peer.verify(std::process::id()).is_ok());
                assert!(!peer.exited());
            }
            command.reply_tx.send(reply).unwrap();
        }
    });

    let request = ManagedRequest::Claim { expected };
    assert!(bound.manage(request.clone()).await.is_err());
    assert!(bound.manage(request.clone()).await.is_err());
    assert_eq!(
        Some(bound.manage(request.clone()).await.unwrap()),
        request.reply()
    );
    server.await.unwrap();
    stop.send(true).unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn disconnect_retracts_a_queued_commit_before_wayland_can_apply_it() {
    use crate::wallpaper::ManagedChange;
    use std::time::Duration;

    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("cancel.sock");
    let listener = bind_private_socket(&path).await.unwrap();
    let (send, mut commands) = mpsc::channel(2);
    let (events, _) = broadcast::channel(2);
    let (stop, shutdown) = watch::channel(false);
    let task = tokio::spawn(run_ipc_server(
        listener,
        path.clone(),
        send,
        events,
        shutdown,
        None,
    ));

    let client = WallpaperdClient::new(&path);
    let expected = ManagedState::initial(std::process::id())
        .advance(ManagedChange::Begin)
        .unwrap()
        .advance(ManagedChange::Display)
        .unwrap();
    let (peer, _) = client.ping_peer().await.unwrap();
    let bound = client.with_peer(peer);
    let sending =
        tokio::spawn(async move { bound.manage(ManagedRequest::Commit { expected }).await });
    let mut queued = commands.recv().await.unwrap();
    assert!(!queued.reply_tx.is_closed());
    sending.abort();
    let _ = sending.await;
    tokio::time::timeout(Duration::from_secs(1), queued.reply_tx.closed())
        .await
        .expect("connection loss must cancel queued commit");
    assert!(queued.reply_tx.is_closed());
    stop.send(true).unwrap();
    task.await.unwrap();
}
