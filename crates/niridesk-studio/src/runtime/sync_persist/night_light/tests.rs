//! Async tests use only local fixture directories and private socket pairs.
//! No running shell, camera, compositor, gamma control or user state is read.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{RpcRequestEnvelope, RpcResponseEnvelope, UiLocale, read_frame, write_frame};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::fs;
use tokio::{net::UnixListener, time::timeout};

#[test]
fn every_stage_has_consistent_bilingual_feedback() {
    for locale in UiLocale::ALL {
        for status in [
            NightStatus::Reading,
            NightStatus::Ready,
            NightStatus::Saving,
            NightStatus::Saved {
                session: true,
                undo: false,
            },
            NightStatus::Saved {
                session: false,
                undo: false,
            },
            NightStatus::Saved {
                session: true,
                undo: true,
            },
            NightStatus::Saved {
                session: false,
                undo: true,
            },
            NightStatus::Failed {
                kind: ErrorKind::AlreadyExists,
                attempted: true,
            },
            NightStatus::Failed {
                kind: ErrorKind::WouldBlock,
                attempted: true,
            },
            NightStatus::Failed {
                kind: ErrorKind::InvalidData,
                attempted: false,
            },
            NightStatus::Failed {
                kind: ErrorKind::Other,
                attempted: true,
            },
        ] {
            let text = status.message(locale);
            assert!(!text.is_empty());
            assert_eq!(validate_single_language_copy(locale, text), Ok(()));
        }
    }
}

async fn serve(listener: UnixListener, version: u8, answer: Option<&str>, replace: Option<&Path>) {
    let (mut peer, _) = listener.accept().await.unwrap();
    let (hello, codec): (RpcRequestEnvelope, _) = read_frame(&mut peer).await.unwrap().unwrap();
    assert_eq!(hello.request, DaemonRequest::Ping);
    write_frame(
        &mut peer,
        codec,
        &RpcResponseEnvelope {
            request_id: hello.request_id,
            response: DaemonResponse::Pong {
                pid: 1,
                protocol_version: version,
                timestamp_ns: 0,
            },
        },
    )
    .await
    .unwrap();
    let request = read_frame::<_, RpcRequestEnvelope>(&mut peer)
        .await
        .unwrap();
    if version != PROTOCOL_VERSION {
        assert!(request.is_none());
        return;
    }
    let (message, codec) = request.unwrap();
    assert_eq!(message.request, DaemonRequest::ReloadNightLight);
    if let Some(path) = replace {
        fs::write(path, r#"{"enabled":false,"custom":22}"#).unwrap();
    }
    if let Some(answer) = answer {
        write_frame(
            &mut peer,
            codec,
            &RpcResponseEnvelope {
                request_id: message.request_id,
                response: DaemonResponse::Ack {
                    message: answer.to_owned(),
                },
            },
        )
        .await
        .unwrap();
        // No fallback SetNightLight request, including after an unexpected ACK.
        assert!(
            read_frame::<_, RpcRequestEnvelope>(&mut peer)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn reload_is_narrow_and_unknown_peers_never_receive_a_second_edit() {
    let acknowledged = "night_light=true kelvin=3300";
    for (version, answer, session, replaced) in [
        (PROTOCOL_VERSION, Some(acknowledged), true, false),
        (PROTOCOL_VERSION, Some("ok"), false, false),
        (PROTOCOL_VERSION, None, false, false),
        (0, Some(acknowledged), false, false),
        (PROTOCOL_VERSION, Some(acknowledged), false, true),
    ] {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.path().to_owned();
        let socket = root.join("shell");
        let listener = UnixListener::bind(&socket).unwrap();
        let path = root.join("night-light.json");
        let source = Document::open_in(&root).unwrap();
        let op = Change::Set {
            enabled: Some(true),
            kelvin: Some(3300),
        };
        let server = serve(
            listener,
            version,
            answer,
            replaced.then_some(path.as_path()),
        );
        let (reply, ()) = timeout(Duration::from_secs(4), async {
            tokio::join!(run(move || root, socket, op, Some(source)), server)
        })
        .await
        .unwrap();
        let after = reply.document.unwrap();
        if replaced {
            assert_eq!(
                reply.status,
                NightStatus::Failed {
                    kind: ErrorKind::AlreadyExists,
                    attempted: true
                }
            );
            assert!(!after.values().enabled);
            assert!(after.undo_preview().is_none());
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                r#"{"enabled":false,"custom":22}"#
            );
        } else {
            assert_eq!(
                reply.status,
                NightStatus::Saved {
                    session,
                    undo: false
                }
            );
            assert_eq!(after.values().kelvin, 3300);
            let root = dir.path().to_owned();
            let offline = root.join("offline");
            let undone = run(move || root, offline, Change::Undo, Some(after)).await;
            assert_eq!(
                undone.status,
                NightStatus::Saved {
                    session: false,
                    undo: true
                }
            );
            assert!(!path.exists());
        }
    }
}

#[tokio::test]
async fn passive_reads_and_stale_writes_never_contact_the_daemon() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("shell");
    let listener = UnixListener::bind(&socket).unwrap();
    let root = dir.path().to_owned();
    let loaded = run(move || root, socket.clone(), Change::Read, None).await;
    assert_eq!(loaded.status, NightStatus::Ready);
    let file = dir.join("night-light.json");
    fs::write(&file, r#"{"enabled":true,"kelvin":2600}"#).unwrap();
    let root = dir.path().to_owned();
    let op = Change::Set {
        enabled: None,
        kelvin: Some(3800),
    };
    let rejected = run(move || root, socket, op, loaded.document).await;
    assert_eq!(
        rejected.status,
        NightStatus::Failed {
            kind: ErrorKind::AlreadyExists,
            attempted: true
        }
    );
    assert_eq!(rejected.document.unwrap().values().kelvin, 2600);
    assert!(
        timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}
