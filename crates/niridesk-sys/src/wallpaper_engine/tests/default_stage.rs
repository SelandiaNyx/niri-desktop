//! Default background ownership requires an explicit, current Full Stage.
//! Exercise the bounded client against a private NDJSON socket. No daemon,
//! user wallpaper, monitor or graphics stack is involved.

use std::time::Duration;

use niridesk_ipc::stage::{MAX_STAGE_IPC_LINE_BYTES, StageRequest};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::super::stage_client::StageClient;
use super::{TempTestDir, build_current_thread_rt};

async fn check(listener: &UnixListener, client: &StageClient, payload: &[u8]) -> bool {
    let serve = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut request)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<StageRequest>(&request).unwrap(),
            StageRequest::Ping
        );
        stream.write_all(payload).await.unwrap();
    };
    let ((), reply) = tokio::join!(serve, client.confirms_default_backdrop(std::process::id()));
    reply.unwrap_or(false)
}

#[test]
fn only_explicit_visible_default_from_same_peer_can_replace_gtk() {
    let dir = TempTestDir::new("stage-background");
    let socket = dir.path().join("background.sock");
    build_current_thread_rt().block_on(async {
        let listener = UnixListener::bind(&socket).unwrap();
        let client = StageClient::new(&socket);
        let pid = std::process::id();
        let mut reply = json!({
            "type": "pong", "role": "full", "pid": pid,
            "main_device_matches": true, "swap_interval": 0, "window_adjacent": false,
            "adaptive_fade": 1.0, "rail_visible": false,
            "active_wallpaper": null, "wallpaper_visible": true
        });
        let line = |reply: &Value| format!("{reply}\n");
        // A hidden rail does not imply that the background is hidden.
        assert!(check(&listener, &client, line(&reply).as_bytes()).await);
        for (field, value) in [
            ("role", json!("wallpaper")),
            ("pid", json!(pid + 1)),
            ("type", json!("ok")),
            ("wallpaper_visible", json!(false)),
            ("active_wallpaper", json!("example.png")),
            ("active_wallpaper", json!("")),
        ] {
            let old = reply[field].take();
            reply[field] = value;
            assert!(
                !check(&listener, &client, line(&reply).as_bytes()).await,
                "{field}"
            );
            reply[field] = old;
        }
        for key in ["wallpaper_visible", "active_wallpaper", "role", "pid"] {
            let mut incomplete = reply.clone();
            incomplete.as_object_mut().unwrap().remove(key);
            assert!(
                !check(&listener, &client, line(&incomplete).as_bytes()).await,
                "{key}"
            );
        }
        assert!(!check(&listener, &client, reply.to_string().as_bytes()).await);
        let mut oversized = vec![b' '; MAX_STAGE_IPC_LINE_BYTES];
        oversized.extend(line(&reply).as_bytes());
        assert!(!check(&listener, &client, &oversized).await);
        assert!(!check(&listener, &client, b"{}\n").await);

        // A new peer at the same name cannot receive a request for the old
        // attachment. A connected but silent endpoint must respect the deadline.
        assert!(client.confirms_default_backdrop(pid + 1).await.is_err());
        let (stream, _) = listener.accept().await.unwrap();
        let mut line = String::new();
        assert_eq!(
            BufReader::new(stream).read_line(&mut line).await.unwrap(),
            0
        );
        assert!(
            client
                .with_timeout(Duration::from_millis(20))
                .confirms_default_backdrop(pid)
                .await
                .is_err()
        );
    });
}
