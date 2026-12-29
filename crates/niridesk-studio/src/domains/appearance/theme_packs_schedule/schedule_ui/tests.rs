//! Synthetic state roots and socket peers only. No real panel, session
//! bus, theme writer or compositor is required for these checks.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, PROTOCOL_VERSION, RpcRequestEnvelope, RpcResponseEnvelope,
    read_frame, write_frame,
};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::{fs, path::Path, time::Duration};
use tokio::{net::UnixListener, time::timeout};
use worker::run;

fn fixed() -> Settings {
    Settings {
        mode: Mode::FixedClock,
        ..Default::default()
    }
}

fn step(action: Action, dir: &Path) -> Work {
    Work {
        action,
        source: Some(Arc::new(DayNightDocument::open_in(dir).unwrap())),
        target: fixed(),
        appearance: Some(Arc::new(AppearanceDocument::open_in(dir).unwrap())),
    }
}

async fn serve(
    listener: UnixListener,
    immediate: bool,
    version: u8,
    answer: Option<&str>,
    replace: Option<&Path>,
) {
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
    let DaemonRequest::ReloadDayNightSchedule { revision, resume } = message.request else {
        panic!("unexpected reload")
    };
    assert_ne!(revision, [0; 32]);
    assert_eq!(resume, immediate);
    if let Some(path) = replace {
        fs::write(path, r#"{"kind":"off","custom":22}"#).unwrap();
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

#[tokio::test]
async fn save_does_not_resume_and_apply_requires_its_own_exact_ack() {
    for (action, version, reply, session, replace) in [
        (
            Action::Save,
            PROTOCOL_VERSION,
            Some("schedule_loaded"),
            true,
            false,
        ),
        (
            Action::Save,
            PROTOCOL_VERSION,
            Some("schedule_applied"),
            false,
            false,
        ),
        (
            Action::Save,
            PROTOCOL_VERSION,
            Some("schedule_loaded"),
            false,
            true,
        ),
        (
            Action::Apply,
            PROTOCOL_VERSION,
            Some("schedule_loaded"),
            false,
            false,
        ),
        (
            Action::Apply,
            PROTOCOL_VERSION,
            Some("schedule_applied"),
            true,
            false,
        ),
        (Action::Apply, PROTOCOL_VERSION, None, false, false),
        (Action::Apply, 0, None, false, false),
        (
            Action::Undo,
            PROTOCOL_VERSION,
            Some("schedule_loaded"),
            true,
            false,
        ),
    ] {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.path().to_owned();
        let socket = root.join("daemon");
        let listener = UnixListener::bind(&socket).unwrap();
        let path = root.join("day-night-schedule.json");
        if action != Action::Save {
            DayNightDocument::open_in(&dir)
                .unwrap()
                .save(fixed())
                .unwrap();
        }
        let work = step(action, &dir);
        let peer = serve(
            listener,
            action == Action::Apply,
            version,
            reply,
            replace.then_some(path.as_path()),
        );
        let (report, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(run(work, socket, move || root), peer)
        })
        .await
        .unwrap();
        let expected = if replace {
            Status::Failed(ErrorKind::AlreadyExists)
        } else if action == Action::Apply {
            Status::Applied(session)
        } else {
            Status::Saved {
                session,
                undo: action == Action::Undo,
                off: action == Action::Undo,
            }
        };
        assert_eq!(report.status, expected);
        assert_eq!(report.source.is_none(), replace);
        assert_eq!(path.exists(), action != Action::Undo);
        assert!(!dir.join("appearance.json").exists());
        assert!(!dir.join("night-light.json").exists());
    }
}

#[tokio::test]
async fn passive_read_stale_save_and_stale_appearance_never_send_commands() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("daemon");
    let listener = UnixListener::bind(&socket).unwrap();
    for action in [Action::Read, Action::Save, Action::Apply] {
        let work = step(action, &dir);
        match action {
            Action::Read => (),
            Action::Save => {
                DayNightDocument::open_in(&dir)
                    .unwrap()
                    .save(fixed())
                    .unwrap();
            }
            Action::Apply => {
                fs::write(dir.join("appearance.json"), r#"{"color_mode":"light"}"#).unwrap();
            }
            Action::Undo => unreachable!(),
        }
        let root = dir.path().to_owned();
        let report = run(work, socket.clone(), move || root).await;
        let expected = if action == Action::Read {
            Status::Ready
        } else {
            Status::Failed(ErrorKind::AlreadyExists)
        };
        assert_eq!(report.status, expected);
    }
    assert!(
        timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn offline_save_and_undo_still_work_and_immediate_switch_does_not_fall_back() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("missing");
    for (action, status) in [
        (
            Action::Save,
            Status::Saved {
                session: false,
                undo: false,
                off: false,
            },
        ),
        (Action::Apply, Status::Applied(false)),
        (
            Action::Undo,
            Status::Saved {
                session: false,
                undo: true,
                off: true,
            },
        ),
    ] {
        let root = dir.path().to_owned();
        let report = run(step(action, &dir), socket.clone(), move || root).await;
        assert_eq!(report.status, status);
    }
    assert!(!dir.join("day-night-schedule.json").exists());
    assert!(!dir.join("appearance.json").exists());
}

#[test]
fn statuses_and_undo_descriptions_are_localized() {
    for loc in UiLocale::ALL {
        for status in [
            Status::Ready,
            Status::Draft,
            Status::Collision,
            Status::ReadOnly,
            Status::Working(Action::Apply),
            Status::Working(Action::Save),
            Status::Working(Action::Undo),
            Status::Working(Action::Read),
            Status::Applied(true),
            Status::Applied(false),
            Status::Failed(ErrorKind::AlreadyExists),
            Status::Failed(ErrorKind::InvalidData),
            Status::Failed(ErrorKind::PermissionDenied),
            Status::Failed(ErrorKind::Other),
            Status::Saved {
                session: true,
                undo: true,
                off: false,
            },
            Status::Saved {
                session: true,
                undo: false,
                off: true,
            },
            Status::Saved {
                session: true,
                undo: false,
                off: false,
            },
            Status::Saved {
                session: false,
                undo: true,
                off: false,
            },
            Status::Saved {
                session: false,
                undo: false,
                off: true,
            },
        ] {
            assert_eq!(
                validate_single_language_copy(loc, status.message(loc)),
                Ok(())
            );
        }
        for mode in [Mode::Off, Mode::SolarLatitude, Mode::FixedClock] {
            assert_eq!(
                validate_single_language_copy(
                    loc,
                    &copy::summary(loc, Settings { mode, ..fixed() })
                ),
                Ok(())
            );
        }
    }
}

#[test]
fn controls_fit_both_languages_and_allow_transient_invalid_clock_edits() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let (view, widgets) = Widgets::build(loc, |_| {});
            let mut source = fixed();
            source.latitude_deg = 78.123456789;
            widgets.load(source);
            for mode in [Mode::Off, Mode::FixedClock, Mode::SolarLatitude] {
                widgets.display(mode, true);
                let draft = widgets.draft(mode, source, false).unwrap();
                assert_eq!(draft.latitude_deg, source.latitude_deg);
                widgets.status.set_text(Status::Draft.message(loc));
                widgets.undo_hint.set_text(&copy::summary(loc, draft));
                widgets
                    .refresh
                    .set_label(tr(loc, "放弃草稿", "Discard draft"));
                widgets.preview(Some(draft), Some(&glib::TimeZone::utc()), loc);
                assert!(view.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            }
            widgets.clock[2].set_value(7.);
            assert!(widgets.draft(Mode::FixedClock, source, false).is_none());
            widgets.clock[3].set_value(1.);
            assert_eq!(
                widgets
                    .draft(Mode::FixedClock, source, false)
                    .unwrap()
                    .night_start_min,
                421
            );
            widgets.display(Mode::FixedClock, false);
            assert!(!widgets.clock[1].is_sensitive());
        }
    });
}
