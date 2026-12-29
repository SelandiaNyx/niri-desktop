//! Local socket pairs and checked synthetic files only. No compositor,
//! existing daemon or per-user application files are accessed.
use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{RpcRequestEnvelope, RpcResponseEnvelope, UiLocale, read_frame, write_frame};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::fs;
use tokio::{net::UnixListener, time::timeout};

#[test]
fn status_copy_uses_one_language() {
    for locale in UiLocale::ALL {
        for status in [
            Status::Reading,
            Status::Ready,
            Status::Saving,
            Status::Applied {
                session: true,
                undo: false,
            },
            Status::Applied {
                session: false,
                undo: false,
            },
            Status::Applied {
                session: true,
                undo: true,
            },
            Status::Applied {
                session: false,
                undo: true,
            },
            Status::Failed(ErrorKind::AlreadyExists),
            Status::Failed(ErrorKind::InvalidData),
            Status::Failed(ErrorKind::Other),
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
    let DaemonRequest::ReloadAppearance { revision } = message.request else {
        panic!("unexpected reload")
    };
    assert_ne!(revision, [0; 32]);
    if let Some(path) = replace {
        fs::write(path, r#"{"reduced_motion":false,"custom":22}"#).unwrap();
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
        // No mutating fallback request, including after an unexpected ACK.
        assert!(
            read_frame::<_, RpcRequestEnvelope>(&mut peer)
                .await
                .unwrap()
                .is_none()
        );
    }
}

fn step(source: AppearanceDocument) -> Work {
    let before = source.values().clone();
    let mut after = before.clone();
    after.reduced_motion = true;
    Work {
        action: Action::Save,
        ticket: 1,
        document: Some(Arc::new(source)),
        before,
        after,
    }
}

#[tokio::test]
async fn require_exact_ack_and_current_revision_with_no_mutating_fallback() {
    for (version, reply, session, replace) in [
        (PROTOCOL_VERSION, Some("appearance_loaded"), true, false),
        (PROTOCOL_VERSION, Some("ok"), false, false),
        (PROTOCOL_VERSION, None, false, false),
        (0, None, false, false),
        (PROTOCOL_VERSION, Some("appearance_loaded"), false, true),
    ] {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.path().to_owned();
        let socket = root.join("daemon");
        let listener = UnixListener::bind(&socket).unwrap();
        let path = root.join("appearance.json");
        let work = step(AppearanceDocument::open_in(&root).unwrap());
        let peer = serve(listener, version, reply, replace.then_some(path.as_path()));
        let (outcome, ()) = timeout(Duration::from_secs(4), async {
            tokio::join!(run(work, socket, move || root), peer)
        })
        .await
        .unwrap();
        let after = outcome.document.unwrap();
        assert_eq!(after.values().reduced_motion, !replace);
        if replace {
            assert_eq!(outcome.status, Status::Failed(ErrorKind::AlreadyExists));
            assert!(after.undo_preview().is_none());
        } else {
            assert_eq!(
                outcome.status,
                Status::Applied {
                    session,
                    undo: false
                }
            );
            assert!(after.undo_preview().is_some());
        }
    }
}

#[tokio::test]
async fn passive_reads_and_stale_writes_never_contact_shell() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("daemon");
    let listener = UnixListener::bind(&socket).unwrap();
    for action in [Action::Refresh, Action::External, Action::Save] {
        let root = dir.path().to_owned();
        let mut work = step(AppearanceDocument::open_in(&root).unwrap());
        work.action = action;
        if action == Action::Save {
            fs::write(dir.join("appearance.json"), r#"{"preset":"manual"}"#).unwrap();
        }
        let outcome = run(work, socket.clone(), move || root).await;
        assert_eq!(
            outcome.status,
            if matches!(action, Action::Refresh | Action::External) {
                Status::Ready
            } else {
                Status::Failed(ErrorKind::AlreadyExists)
            }
        );
        assert!(!dir.join("preference-history").exists());
    }
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}
