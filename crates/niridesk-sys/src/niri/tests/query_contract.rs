//! Read-only Niri queries and the initial event burst. The default fixture
//! owns its socket and checks every request. Even with an active desktop,
//! this suite must never discover or subscribe to the login compositor.

use super::super::socket_io::{BoundedLineStatus, MAX_NIRI_EVENT_LINE_BYTES, read_line_bounded};
use super::super::{
    NiriClient, NiriLiveState, is_valid_niri_socket_path, owned_unix_socket_mtime, parse_niri_event,
};
use crate::fs_safe::sockets::SocketWorkspace;
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

async fn query_and_subscribe(client: &NiriClient) {
    assert!(!client.version().await.expect("query Version").is_empty());
    assert!(!client.outputs().await.expect("query Outputs").is_empty());
    assert!(
        !client
            .workspaces()
            .await
            .expect("query Workspaces")
            .is_empty()
    );
    client.windows().await.expect("query Windows");
    client
        .keyboard_layouts()
        .await
        .expect("query KeyboardLayouts");
    client.overview_state().await.expect("query OverviewState");

    let mut reader = client
        .open_raw_event_stream()
        .await
        .expect("open EventStream");
    let mut state = NiriLiveState::default();
    let mut line = Vec::new();
    for _ in 0..4 {
        line.clear();
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            read_line_bounded(&mut reader, &mut line, MAX_NIRI_EVENT_LINE_BYTES),
        )
        .await
        .expect("EventStream burst timeout")
        .expect("read EventStream frame");
        assert_eq!(status, BoundedLineStatus::Complete);
        let event =
            parse_niri_event(std::str::from_utf8(&line).unwrap()).expect("parse burst event");
        state.apply_event(&event);
    }
    assert!(!state.workspaces.is_empty());
}

async fn serve_queries(listener: UnixListener) {
    let workspaces = json!([{"id":1,"idx":1,"output":"test","is_active":true}]);
    for (request, reply) in [
        ("Version", json!({"Version":"fixture"})),
        ("Outputs", json!({"Outputs":{"test":{"name":"test"}}})),
        ("Workspaces", json!({"Workspaces":workspaces})),
        ("Windows", json!({"Windows":[]})),
        (
            "KeyboardLayouts",
            json!({"KeyboardLayouts":{"names":["test"],"current_idx":0}}),
        ),
        ("OverviewState", json!({"OverviewState":{"is_open":false}})),
        ("EventStream", json!("Handled")),
    ] {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut line = Vec::new();
        assert_eq!(
            read_line_bounded(&mut BufReader::new(read), &mut line, 256)
                .await
                .unwrap(),
            BoundedLineStatus::Complete
        );
        assert_eq!(serde_json::from_slice::<String>(&line).unwrap(), request);
        let envelope = json!({"Ok":reply});
        write
            .write_all(format!("{envelope}\n").as_bytes())
            .await
            .unwrap();
        if request == "EventStream" {
            for event in [
                json!({"WorkspacesChanged":{"workspaces":workspaces}}),
                json!({"WindowsChanged":{"windows":[]}}),
                json!({"KeyboardLayoutSwitched":{"idx":0}}),
                json!({"OverviewOpenedOrClosed":{"is_open":false}}),
            ] {
                write
                    .write_all(format!("{event}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    }
}

#[tokio::test]
async fn queries_isolated_niri_readonly() {
    let fixture = SocketWorkspace::new().unwrap();
    let socket = fixture.join("queries.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let client = NiriClient::new(socket);
    // Join both futures here so a timeout or panic cannot leave a server
    // running against a workspace that has already begun cleanup.
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(serve_queries(listener), query_and_subscribe(&client));
    })
    .await
    .expect("private query fixture timed out");
}

#[tokio::test]
#[ignore = "requires a nested compositor and NIRIDESK_TEST_NIRI_SOCKET"]
async fn queries_nested_niri_readonly() {
    // from_env() may discover a recent socket even when NIRI_SOCKET is unset.
    // This opt-in check must fail on a missing or stale target instead.
    let path = PathBuf::from(
        std::env::var_os("NIRIDESK_TEST_NIRI_SOCKET").expect("set NIRIDESK_TEST_NIRI_SOCKET"),
    );
    assert!(is_valid_niri_socket_path(&path));
    assert!(owned_unix_socket_mtime(&path).is_some());
    query_and_subscribe(&NiriClient::new(path)).await;
}
