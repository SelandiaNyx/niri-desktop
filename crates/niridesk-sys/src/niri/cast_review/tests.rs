//! Scripted, same-user local Unix sockets only. Exercise Niri wire shapes,
//! stale identities, acknowledgement vs. effect and private error handling.
//! The fixture never reads NIRI_SOCKET or requests an actual capture.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

struct Peer {
    _dir: SocketWorkspace,
    path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Peer {
    fn scripted(steps: Vec<(Value, Value)>) -> Self {
        let dir = SocketWorkspace::new().unwrap();
        let path = dir.path().join("fake.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let task = tokio::spawn(async move {
            for (expected, response) in steps {
                let (socket, _) = listener.accept().await.unwrap();
                let mut io = BufReader::new(socket);
                let mut frame = String::new();
                io.read_line(&mut frame).await.unwrap();
                assert_eq!(serde_json::from_str::<Value>(&frame).unwrap(), expected);
                io.write_all(format!("{response}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        Self {
            _dir: dir,
            path,
            task,
        }
    }

    async fn review(&self) -> CastReview {
        CastReview::open(self.path.clone()).await.unwrap()
    }

    async fn finish(self) {
        timeout(Duration::from_secs(2), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

fn cast(session: u64, stream: u64, dynamic: bool, active: bool) -> Value {
    json!({
        "session_id": session, "stream_id": stream, "kind": "PipeWire",
        "target": { "Output": { "name": "Demo-A" } },
        "is_dynamic_target": dynamic, "is_active": active, "pw_node_id": stream + 1,
    })
}

fn casts(streams: &[Value]) -> (Value, Value) {
    (json!("Casts"), json!({"Ok": {"Casts": streams}}))
}

fn handled(action: Value) -> (Value, Value) {
    (json!({"Action": action}), json!({"Ok": "Handled"}))
}

fn windows(title: &str) -> (Value, Value) {
    (
        json!("Windows"),
        json!({"Ok": {"Windows": [
            {"id": 1, "app_id":"a", "title":"First", "pid":10000001},
            {"id": 8, "app_id":"b", "title":title, "pid":10000002},
            {"id": 9, "app_id":"self", "pid":std::process::id()}
        ]}}),
    )
}

fn output(name: &str, serial: &str) -> Value {
    json!({
        "name":name, "serial": serial,
        "current_mode": 0, "modes":[{"width":1280,"height":720,"refresh_rate":60000}],
        "logical":{"x":0,"y":0,"width":1280,"height":720,"scale":1.0,"transform":"Normal"}
    })
}

fn outputs(serial: &str) -> (Value, Value) {
    (
        json!("Outputs"),
        json!({"Ok":{"Outputs":{
            "Demo-A":output("Demo-A","A"),
            "Demo-B":output("Demo-B",serial),
            "Off":{"name":"Off"}
        }}}),
    )
}

#[tokio::test]
async fn stop_session_once_including_paused_streams_without_touching_other_sessions() {
    let before = vec![
        cast(7, 51, true, true),
        cast(3, 42, false, true),
        cast(7, 13, false, false),
    ];
    let peer = Peer::scripted(vec![
        casts(&before),
        casts(&before),
        handled(json!({"StopCast":{"session_id":7}})),
        casts(&[before[1].clone()]),
    ]);
    let review = peer.review().await;
    assert_eq!(
        review.sessions().map(<[_]>::len).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(matches!(review.prepare_stop(51), Err(CastIssue::Changed)));
    review.prepare_stop(7).unwrap().apply().await.unwrap();
    peer.finish().await;
}

#[tokio::test]
async fn only_explicit_window_id_changes_all_dynamic_targets_including_paused_streams() {
    let before = vec![
        cast(2, 20, true, false),
        cast(1, 10, true, true),
        cast(1, 11, false, true),
    ];
    let mut after = before.clone();
    for row in &mut after[..2] {
        row["target"] = json!({"Window":{"id":8}});
    }
    let peer = Peer::scripted(vec![
        casts(&before),
        windows("Second"),
        windows("Second"),
        casts(&before),
        handled(json!({"SetDynamicCastWindow":{"id":8}})),
        casts(&after),
        windows("Second"),
    ]);
    let review = peer.review().await;
    assert_eq!(review.dynamic_scope(), (2, 2));
    let choices = review.choices(ChoiceKind::Window).await.unwrap();
    assert_eq!(choices.len(), 2);
    assert!(matches!(
        choices[1].label(),
        ChoiceLabel::Window { id: 8, .. }
    ));
    choices[1].prepare().apply().await.unwrap();
    peer.finish().await;
}

#[tokio::test]
async fn explicitly_selected_active_output_is_verified_by_connector_and_identity() {
    let before = [cast(1, 10, true, false)];
    let mut after = before.clone();
    after[0]["target"] = json!({"Output":{"name":"Demo-B"}});
    let peer = Peer::scripted(vec![
        casts(&before),
        outputs("B"),
        outputs("B"),
        casts(&before),
        handled(json!({"SetDynamicCastMonitor":{"output":"Demo-B"}})),
        casts(&after),
        outputs("B"),
    ]);
    let choices = peer
        .review()
        .await
        .choices(ChoiceKind::Output)
        .await
        .unwrap();
    assert_eq!(choices.len(), 2);
    assert!(matches!(
        choices[1].label(),
        ChoiceLabel::Output { name: "Demo-B" }
    ));
    choices[1].prepare().apply().await.unwrap();
    peer.finish().await;
}

#[tokio::test]
async fn changed_window_or_reused_connector_refuses_the_operation_before_dispatch() {
    let before = [cast(1, 10, true, true)];
    for (kind, first, later) in [
        (ChoiceKind::Output, outputs("B"), outputs("Replacement")),
        (
            ChoiceKind::Window,
            windows("Unclassified"),
            windows("Confidential"),
        ),
    ] {
        let peer = Peer::scripted(vec![casts(&before), first, later]);
        let options = peer.review().await.choices(kind).await.unwrap();
        assert_eq!(options[1].prepare().apply().await, Err(CastIssue::Changed));
        peer.finish().await;
    }
}

#[tokio::test]
async fn added_or_missing_stream_requires_review_again() {
    let before = [cast(1, 10, true, true)];
    for after in [vec![before[0].clone(), cast(1, 11, true, false)], vec![]] {
        for clear in [true, false] {
            let peer = Peer::scripted(vec![casts(&before), casts(&after)]);
            let review = peer.review().await;
            let plan = if clear {
                review.prepare_clear()
            } else {
                review.prepare_stop(1)
            }
            .unwrap();
            assert_eq!(plan.apply().await, Err(CastIssue::Changed));
            peer.finish().await;
        }
    }
}

#[tokio::test]
async fn handled_only_is_not_success_and_never_resends_the_action() {
    let before = [cast(1, 10, true, true)];
    let peer = Peer::scripted(vec![
        casts(&before),
        casts(&before),
        handled(json!({"ClearDynamicCastTarget":{}})),
        casts(&before),
        casts(&before),
        casts(&before),
    ]);
    let plan = peer.review().await.prepare_clear().unwrap();
    assert_eq!(plan.apply().await, Err(CastIssue::Unverified));
    peer.finish().await;
}

#[tokio::test]
async fn explicit_clear_requires_blank_targets_not_a_stopped_session() {
    let before = [cast(1, 10, true, true)];
    let mut blank = before.clone();
    blank[0]["target"] = json!({"Nothing":{}});
    let peer = Peer::scripted(vec![
        casts(&before),
        casts(&before),
        handled(json!({"ClearDynamicCastTarget":{}})),
        casts(&blank),
    ]);
    peer.review()
        .await
        .prepare_clear()
        .unwrap()
        .apply()
        .await
        .unwrap();
    peer.finish().await;
}

#[tokio::test]
async fn mixed_unknown_or_incomplete_streams_do_not_authorize_controls() {
    for kind in ["WlrScreencopy", "NewProtocol"] {
        let mut other = cast(1, 2, true, true);
        other["kind"] = json!(kind);
        let peer = Peer::scripted(vec![casts(&[cast(1, 1, true, true), other])]);
        let review = peer.review().await;
        assert!(!review.can_switch());
        assert!(matches!(
            review.prepare_stop(1),
            Err(CastIssue::Unsupported)
        ));
        peer.finish().await;
    }
    let mut malformed = cast(1, 1, true, true);
    malformed
        .as_object_mut()
        .unwrap()
        .remove("is_dynamic_target");
    for list in [
        vec![malformed],
        vec![cast(1, 1, true, true), cast(2, 1, true, true)],
    ] {
        let peer = Peer::scripted(vec![casts(&list)]);
        assert!(matches!(
            CastReview::open(peer.path.clone()).await,
            Err(CastIssue::Unsupported)
        ));
        peer.finish().await;
    }
}

#[tokio::test]
async fn compositor_errors_never_return_private_diagnostics() {
    let rows = [cast(7, 8, true, true)];
    let peer = Peer::scripted(vec![
        casts(&rows),
        casts(&rows),
        (
            json!({"Action":{"StopCast":{"session_id":7}}}),
            json!({"Err":"private window title"}),
        ),
    ]);
    let result = peer.review().await.prepare_stop(7).unwrap().apply().await;
    assert_eq!(result, Err(CastIssue::Rejected));
    assert!(!format!("{result:?}").contains("private"));
    peer.finish().await;
}

#[tokio::test]
async fn refuse_redirected_and_replaced_socket_before_an_action() {
    let peer = Peer::scripted(vec![casts(&[cast(1, 1, true, true)])]);
    let redirect = peer.path.with_extension("link");
    std::os::unix::fs::symlink(&peer.path, &redirect).unwrap();
    assert!(matches!(
        CastReview::open(redirect).await,
        Err(CastIssue::Unavailable)
    ));
    let plan = peer.review().await.prepare_stop(1).unwrap();
    std::fs::remove_file(&peer.path).unwrap();
    let _replacement = UnixListener::bind(&peer.path).unwrap();
    assert_eq!(plan.apply().await, Err(CastIssue::Changed));
    peer.finish().await;
}

#[tokio::test]
async fn only_a_complete_bound_event_batch_survives_to_dispatch() {
    use crate::niri::{NiriEvent, NiriLiveState};

    let dir = SocketWorkspace::new().unwrap();
    let path = dir.path().join("lease.sock");
    let _listener = UnixListener::bind(&path).unwrap();
    let connection = CastConnection::new(Socket::pin(path).await.unwrap());
    let mut live = NiriLiveState {
        connected: true,
        cast_origin: Some(connection.0.clone()),
        ..Default::default()
    };
    let item: NiriCast = serde_json::from_value(cast(7, 8, true, true)).unwrap();
    live.apply_event(&NiriEvent::CastStartedOrChanged { cast: item.clone() });
    assert!(matches!(live.review_casts(), Err(CastIssue::Changed)));
    live.apply_event(&NiriEvent::CastsChanged {
        casts: vec![item.clone(), item.clone()],
    });
    assert!(matches!(live.review_casts(), Err(CastIssue::Changed)));
    let initial = NiriEvent::CastsChanged { casts: vec![item] };
    live.apply_event(&initial);
    let stale = live.review_casts().unwrap().prepare_stop(7).unwrap();
    live.apply_event(&NiriEvent::Unknown(
        json!({"CastStopped":{"missing":"stream"}}),
    ));
    assert!(matches!(live.review_casts(), Err(CastIssue::Changed)));
    live.apply_event(&initial);
    let fresh = live.review_casts().unwrap().prepare_stop(7).unwrap();
    assert_eq!(stale.apply().await, Err(CastIssue::Changed));
    drop(connection);
    assert_eq!(fresh.apply().await, Err(CastIssue::Changed));
    assert!(matches!(live.review_casts(), Err(CastIssue::Unavailable)));
}

#[tokio::test]
async fn stop_all_covers_paused_sessions_but_never_claims_to_stop_other_protocols() {
    for mixed in [false, true] {
        let mut remainder = vec![];
        if mixed {
            let mut unsupported = cast(11, 12, false, true);
            unsupported["kind"] = json!("WlrScreencopy");
            remainder.push(unsupported);
        }
        let mut second = remainder.clone();
        second.push(cast(2, 4, false, false));
        let mut all = second.clone();
        all.extend([cast(1, 2, true, true), cast(1, 3, false, true)]);
        let peer = Peer::scripted(vec![
            casts(&all),
            casts(&all),
            handled(json!({"StopCast":{"session_id":1}})),
            casts(&second),
            casts(&second),
            handled(json!({"StopCast":{"session_id":2}})),
            casts(&remainder),
            casts(&remainder),
        ]);
        let result = peer.review().await.stop_all().await;
        assert_eq!(
            result,
            if mixed {
                Err(CastIssue::Unverified)
            } else {
                Ok(2)
            }
        );
        peer.finish().await;
    }
}

#[tokio::test]
async fn first_target_waits_for_node_assignment_without_permitting_replacement() {
    // Niri lists a dynamic stream with target Nothing and a null node until
    // the first selection. The fixed sibling already owns a different node.
    let mut before = [cast(1, 10, true, false), cast(1, 11, false, false)];
    before[0]["pw_node_id"] = Value::Null;
    before[0]["target"] = json!({"Nothing":{}});
    let mut pending = before.clone();
    pending[0]["target"] = json!({"Output":{"name":"Demo-B"}});
    let mut connected = pending.clone();
    connected[0]["pw_node_id"] = json!(34);
    let peer = Peer::scripted(vec![
        casts(&before),
        outputs("B"),
        outputs("B"),
        casts(&before),
        handled(json!({"SetDynamicCastMonitor":{"output":"Demo-B"}})),
        casts(&pending),
        casts(&connected),
        outputs("B"),
    ]);
    let choices = peer
        .review()
        .await
        .choices(ChoiceKind::Output)
        .await
        .unwrap();
    choices[1].prepare().apply().await.unwrap();
    peer.finish().await;

    let mut other = connected.clone();
    other[0]["pw_node_id"] = json!(91);
    other[0]["target"] = json!({"Output":{"name":"Demo-A"}});
    let peer = Peer::scripted(vec![
        casts(&connected),
        outputs("B"),
        outputs("B"),
        casts(&connected),
        handled(json!({"SetDynamicCastMonitor":{"output":"Demo-A"}})),
        casts(&other),
        casts(&other),
        casts(&other),
    ]);
    let choices = peer
        .review()
        .await
        .choices(ChoiceKind::Output)
        .await
        .unwrap();
    assert_eq!(
        choices[0].prepare().apply().await,
        Err(CastIssue::Unverified)
    );
    peer.finish().await;
}
