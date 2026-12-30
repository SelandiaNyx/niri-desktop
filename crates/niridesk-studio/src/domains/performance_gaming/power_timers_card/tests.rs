//! Private timers UI, worker and synthetic socket checks.

use super::*;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, ErrorCode, PROTOCOL_VERSION, RpcRequestEnvelope,
    RpcResponseEnvelope, read_frame, write_frame,
};
use niridesk_sys::{PowerTimer, fs_safe::sockets::SocketWorkspace};
use std::{fs, io::ErrorKind, path::Path};
use tokio::net::UnixListener;

mod mapped;

async fn serve(listener: UnixListener, version: u8, ack: Option<&str>, changed: Option<&Path>) {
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
    let read = read_frame::<_, RpcRequestEnvelope>(&mut peer)
        .await
        .unwrap();
    if version != PROTOCOL_VERSION {
        assert!(read.is_none());
        return;
    }
    let (request, codec) = read.unwrap();
    assert_eq!(request.request, DaemonRequest::ReloadPowerTimers);
    if let Some(path) = changed {
        fs::write(path, r#"{"manual":7,"screen_minutes":8}"#).unwrap();
    }
    let response = match ack {
        Some(message) => DaemonResponse::Ack {
            message: message.into(),
        },
        None => DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "offline".into(),
        },
    };
    write_frame(
        &mut peer,
        codec,
        &RpcResponseEnvelope {
            request_id: request.request_id,
            response,
        },
    )
    .await
    .unwrap();
    assert!(
        read_frame::<_, RpcRequestEnvelope>(&mut peer)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn idle_policy_request_never_trusts_unknown_old_ephemeral_or_replaced_state() {
    for (version, ack, changed, queued) in [
        (PROTOCOL_VERSION, Some("power_timers_queued"), false, true),
        (
            PROTOCOL_VERSION,
            Some("power timers reloaded"),
            false,
            false,
        ),
        (PROTOCOL_VERSION, Some("power_timers_preview"), false, false),
        (PROTOCOL_VERSION, None, false, false),
        (PROTOCOL_VERSION, Some("power_timers_queued"), true, false),
        (0, Some("ok"), false, false),
    ] {
        let fixture = SocketWorkspace::new().unwrap();
        let root = fixture.path().to_owned();
        let socket = root.join("timers");
        let listener = UnixListener::bind(&socket).unwrap();
        let path = root.join("power.json");
        fs::write(&path, "{\"manual\":7}").unwrap();
        let source = PowerTimersDocument::open_in(&root).unwrap();
        let (report, ()) = tokio::join!(
            worker::perform(
                move || root,
                socket,
                Some(source),
                Action::Set(PowerTimer::Screen, 30)
            ),
            serve(listener, version, ack, changed.then_some(path.as_path())),
        );
        let doc = report.current.unwrap();
        if changed {
            assert_eq!(report.status, Status::Failed(ErrorKind::AlreadyExists));
            assert_eq!(doc.values().screen_minutes, 8);
            assert!(doc.undo_preview().is_none());
        } else {
            assert_eq!(
                report.status,
                Status::Reload {
                    saved: true,
                    queued
                }
            );
            assert_eq!(doc.values().screen_minutes, 30);
            assert!(doc.undo_preview().is_some());
        }
        assert!(fs::read_to_string(path).unwrap().contains("\"manual\":7"));
    }
}

#[tokio::test]
async fn idle_policy_custom_and_never_only_request_a_timer_reload_after_saving() {
    use tokio::time::{Duration, timeout};
    let fixture = SocketWorkspace::new().unwrap();
    let path = fixture.join("power.json");
    let original = r#"{"lock_minutes":8,"screen_minutes":16,"suspend_minutes":33,"extra":1.200}"#;
    fs::write(&path, original).unwrap();
    let mut doc = PowerTimersDocument::open_in(&fixture).unwrap();
    for (i, timer) in PowerTimer::ALL.into_iter().enumerate() {
        for (n, minutes) in [0, 47].into_iter().enumerate() {
            let old = doc.values();
            for (step, action) in [Action::Set(timer, minutes), Action::Undo]
                .into_iter()
                .enumerate()
            {
                let root = fixture.path().to_owned();
                let socket = root.join(format!("timer-{i}-{n}-{step}"));
                let listener = UnixListener::bind(&socket).unwrap();
                let (report, ()) = timeout(Duration::from_secs(4), async {
                    tokio::join!(
                        worker::perform(move || root, socket, Some(doc), action),
                        serve(
                            listener,
                            PROTOCOL_VERSION,
                            Some("power_timers_queued"),
                            None
                        ),
                    )
                })
                .await
                .unwrap();
                assert_eq!(
                    report.status,
                    Status::Reload {
                        saved: true,
                        queued: true
                    }
                );
                doc = report.current.unwrap();
                for key in PowerTimer::ALL {
                    let expected = if key == timer && step == 0 {
                        minutes
                    } else {
                        key.minutes(old)
                    };
                    assert_eq!(key.minutes(doc.values()), expected);
                }
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
    }
    let root = fixture.path().to_owned();
    let socket = root.join("invalid");
    let listener = UnixListener::bind(&socket).unwrap();
    let report = worker::perform(
        move || root,
        socket,
        Some(doc),
        Action::Set(PowerTimer::Lock, PowerTimer::MAX_MINUTES + 1),
    )
    .await;
    assert_eq!(report.status, Status::Failed(ErrorKind::InvalidInput));
    assert!(
        timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[tokio::test]
async fn idle_policy_missing_daemon_can_still_undo_and_replaced_xdg_root_cannot_receive_edits() {
    let fixture = SocketWorkspace::new().unwrap();
    let root = fixture.path().to_owned();
    let socket = root.join("offline");
    let open = worker::perform(
        {
            let root = root.clone();
            move || root
        },
        socket.clone(),
        None,
        Action::Read,
    )
    .await;
    assert_eq!(open.status, Status::Ready);
    let saved = worker::perform(
        {
            let root = root.clone();
            move || root
        },
        socket.clone(),
        open.current,
        Action::Set(PowerTimer::Suspend, 0),
    )
    .await;
    assert_eq!(
        saved.status,
        Status::Reload {
            saved: true,
            queued: false
        }
    );
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    let stale = worker::perform(
        move || other,
        socket.clone(),
        saved.current.clone(),
        Action::Undo,
    )
    .await;
    assert_eq!(stale.status, Status::Failed(ErrorKind::AlreadyExists));
    let restored = worker::perform(move || root, socket, saved.current, Action::Undo).await;
    assert!(restored.current.unwrap().undo_preview().is_none());
    assert!(!fixture.join("power.json").exists());
    assert!(!fixture.join("other/power.json").exists());
}

#[test]
fn idle_policy_private_panel_is_read_only_during_refresh() {
    use crate::run_on_adw_test_thread;
    use niridesk_design::validate_single_language_copy;
    let fixture = SocketWorkspace::new().unwrap();
    let source = PowerTimersDocument::open_in(&fixture).unwrap();
    let saved = source.set(PowerTimer::Screen, 30).unwrap();
    run_on_adw_test_thread(move || {
        for l in UiLocale::ALL {
            let (card, ui, actions) = controls::build(l);
            ui.update(None, Status::Working, l, false);
            assert!(actions.iter().all(|(b, _)| !b.is_sensitive()));
            ui.update(Some(&saved), Status::Ready, l, true);
            for (button, action) in &actions {
                assert_eq!(button.is_sensitive(), *action == Action::Read);
            }
            ui.update(Some(&saved), Status::Ready, l, false);
            assert!(
                actions
                    .iter()
                    .any(|(b, a)| *a == Action::Undo && b.is_sensitive())
            );
            for status in [
                Status::Ready,
                Status::Working,
                Status::Failed(ErrorKind::AlreadyExists),
                Status::Failed(ErrorKind::InvalidData),
                Status::Failed(ErrorKind::Other),
                Status::Reload {
                    saved: true,
                    queued: false,
                },
                Status::Reload {
                    saved: false,
                    queued: true,
                },
            ] {
                assert_eq!(
                    validate_single_language_copy(l, &controls::copy(status, l)),
                    Ok(())
                );
            }
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 640, "minimum width {width}");
            eprintln!("IDLE_POLICY_GTK_COMPLETED {l:?} min={width}");
        }
    });
}
