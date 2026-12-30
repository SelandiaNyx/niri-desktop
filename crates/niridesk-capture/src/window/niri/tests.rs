//! Scripted private socket pairs exercise cancellation, lost mappings,
//! denied IPC and old compositors without ever opening a desktop socket.

use super::*;
use crate::window::legacy;
use serde_json::json;
use std::io::{BufRead, Write};

const SELECTED: &str = r#"{"Ok":{"PickedWindow":{"id":29,"pid":17,"title":"same"}}}"#;
const WINDOWS: &str =
    r#"{"Ok":{"Windows":[{"id":6,"pid":17,"title":"same"},{"id":29,"pid":17,"title":"changed"}]}}"#;

async fn fixture(replies: &[&str]) -> (Stream, UnixStream) {
    let (client, mut server) = UnixStream::pair().unwrap();
    for reply in replies {
        server.write_all(reply.as_bytes()).await.unwrap();
        server.write_all(b"\n").await.unwrap();
    }
    (BufReader::new(client), server)
}

async fn assert_messages(mut server: UnixStream, expected: &[&str]) {
    let mut requests = String::new();
    timeout(IPC_TIMEOUT, server.read_to_string(&mut requests))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.lines().collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn cancellation_wrong_owner_and_unrecognized_selection_never_capture_focus() {
    for response in [r#"{"Ok":{"PickedWindow":null}}"#, SELECTED] {
        let (stream, server) = fixture(&[response]).await;
        assert!(matches!(
            Target::resolve(stream, true, Some(17)).await,
            Err(Error::Cancelled)
        ));
        assert_messages(server, &[r#""PickWindow""#]).await;
    }
    for response in [
        r#"{"Ok":{"PickedWindow":{"id":29,"pid":null}}}"#,
        r#"{"Ok":{"PickedWindow":{"id":29,"pid":0}}}"#,
        r#"{"Err":"denied"}"#,
        r#"{"Ok":{"FocusedWindow":{"id":29}}}"#,
        r#"{"Ok":{"PickedWindow":{"id":"29"}}}"#,
        r#"{"Ok":{"PickedWindow":{"id":-1}}}"#,
        r#"{"Ok":{"PickedWindow":{"id":1,"id":2}}}"#,
        "not a reply",
    ] {
        let (stream, server) = fixture(&[response]).await;
        assert!(matches!(
            Target::resolve(stream, true, Some(17)).await,
            Err(Error::WindowUnavailable)
        ));
        assert_messages(server, &[r#""PickWindow""#]).await;
    }
}

#[tokio::test]
async fn active_window_is_separate_and_rejects_a_missing_focus() {
    let (stream, server) = fixture(&[r#"{"Ok":{"FocusedWindow":null}}"#]).await;
    assert!(matches!(
        Target::resolve(stream, false, None).await,
        Err(Error::NoFocusedWindow)
    ));
    assert_messages(server, &[r#""FocusedWindow""#]).await;
    let (stream, server) =
        fixture(&[r#"{"Ok":{"FocusedWindow":{"id":6,"pid":17}}}"#, WINDOWS]).await;
    let target = Target::resolve(stream, false, None).await.unwrap();
    assert_eq!(target.id(), 6);
    drop(target);
    assert_messages(server, &[r#""FocusedWindow""#, r#""Windows""#]).await;
}

#[tokio::test]
async fn titles_are_irrelevant_but_closure_pid_replacement_and_duplicated_ids_are_fatal() {
    for changed in [
        r#"{"Ok":{"Windows":[{"id":6,"pid":17,"title":"same"}]}}"#,
        r#"{"Ok":{"Windows":[{"id":29,"pid":19}]}}"#,
        r#"{"Ok":{"Windows":[{"id":29,"pid":17},{"id":29,"pid":17}]}}"#,
        r#"{"Ok":{"Windows":[{"id":29}]}}"#,
        r#"{"Err":"disconnected"}"#,
    ] {
        let (stream, server) = fixture(&[SELECTED, WINDOWS, changed]).await;
        let mut target = Target::resolve(stream, true, Some(100)).await.unwrap();
        assert_eq!(target.id(), 29);
        assert!(target.verify().await.is_err());
        drop(target);
        assert_messages(server, &[r#""PickWindow""#, r#""Windows""#, r#""Windows""#]).await;
    }
}

#[tokio::test]
async fn ipc_never_waits_forever_or_accepts_an_oversized_prefix() {
    let (mut stream, _held) = fixture(&[]).await;
    assert!(matches!(
        request(&mut stream, PICK, Duration::from_millis(12)).await,
        Err(Error::WindowPickTimeout)
    ));
    let (mut stream, mut server) = fixture(&[]).await;
    server.write_all(SELECTED.as_bytes()).await.unwrap();
    assert!(
        request(&mut stream, "x", Duration::from_millis(12))
            .await
            .is_err()
    );
    let (mut stream, mut server) = fixture(&[]).await;
    let sender = tokio::spawn(async move {
        let oversized = format!("{SELECTED}{}\n", " ".repeat(MAX_REPLY));
        let _ = server.write_all(oversized.as_bytes()).await;
    });
    assert!(request(&mut stream, "x", IPC_TIMEOUT).await.is_err());
    drop(stream);
    sender.await.unwrap();
}

#[tokio::test]
async fn legacy_never_changes_the_clipboard_for_save_only_or_an_unsupported_release() {
    let (stream, server) = fixture(&[SELECTED, WINDOWS]).await;
    let mut target = Target::resolve(stream, true, None).await.unwrap();
    assert!(matches!(
        legacy::by_id(&mut target, false, false).await,
        Err(Error::WindowCopyRequired)
    ));
    drop(target);
    assert_messages(server, &[r#""PickWindow""#, r#""Windows""#]).await;

    for release in [
        "25.08",
        "25.08 (v25.08)",
        "unknown",
        "26.13",
        "25",
        "2024.12",
        "26.+1",
    ] {
        let version = json!({"Ok":{"Version":release}}).to_string();
        let (stream, server) = fixture(&[SELECTED, WINDOWS, &version]).await;
        let mut target = Target::resolve(stream, true, None).await.unwrap();
        assert!(target.direct("/unused", false).await.is_err());
        drop(target);
        assert_messages(server, &[r#""PickWindow""#, r#""Windows""#, r#""Version""#]).await;
    }
}

#[tokio::test]
async fn legacy_receipt_requires_an_id_action_and_an_independent_complete_png() {
    let image = cairo::ImageSurface::create(cairo::Format::ARgb32, 8, 5).unwrap();
    let png = crate::surface_to_png_bytes(&image).unwrap();
    for bytes in [Vec::new(), vec![42; 60], png] {
        let valid = bytes.starts_with(b"\x89PNG");
        let (stream, server) = fixture(&[
            SELECTED,
            WINDOWS,
            r#"{"Ok":{"Version":"25.11 (v25.11)"}}"#,
            WINDOWS,
        ])
        .await;
        let mut target = Target::resolve(stream, true, None).await.unwrap();
        let mut server = server.into_std().unwrap();
        server.set_nonblocking(false).unwrap();
        server.set_read_timeout(Some(IPC_TIMEOUT)).unwrap();
        // The compositor does its encoding on a different thread, after
        // acknowledging dispatch. Simulate even empty and truncated writes.
        let compositor = std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(&mut server);
            let mut request = String::new();
            for _ in 0..5 {
                request.clear();
                assert_ne!(reader.read_line(&mut request).unwrap(), 0);
            }
            let request: serde_json::Value = serde_json::from_str(&request).unwrap();
            let action = &request["Action"]["ScreenshotWindow"];
            assert_eq!(action["id"], 29);
            assert_eq!(action["show_pointer"], true);
            assert_eq!(action["send_notification"], false);
            let path = action["path"].as_str().unwrap();
            assert!(path.starts_with(&format!("/proc/{}/fd/", std::process::id())));
            server.write_all(b"{\"Ok\":\"Handled\"}\n").unwrap();
            std::fs::write(path, bytes).unwrap();
        });
        let frame = legacy::by_id(&mut target, true, true).await;
        compositor.join().unwrap();
        assert_eq!(frame.is_ok(), valid);
        if let Ok(frame) = frame {
            assert_eq!((frame.width(), frame.height()), (8, 5));
        }
    }
}
