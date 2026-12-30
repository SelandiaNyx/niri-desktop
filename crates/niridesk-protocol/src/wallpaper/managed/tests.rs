//! Keep the NDJSON wire additive. State transitions never imply a visible
//! frame merely because a command was accepted, queued or reconnected.

use super::*;
use crate::wallpaper::{IpcRequest, IpcResponse};

#[test]
fn only_presentation_and_commit_replace_the_previous_generation() {
    use ManagedChange::*;
    let initial = ManagedState::initial(314);
    let first = initial.advance(Begin).unwrap();
    assert!(first.advance(Commit).is_none());
    assert!(first.advance(Claim).is_none());
    assert!(first.advance(Retire).is_none());
    assert!(first.advance(Begin).is_none());
    let shown = first.advance(Display).unwrap();
    assert_eq!(shown.installed, None);
    assert!(shown.advance(Display).is_none());
    let live = shown.advance(Commit).unwrap();
    assert_eq!(live.installed, Some(1));
    assert!(live.advance(Commit).is_none());
    let next = live.advance(Begin).unwrap();
    for result in [Reject, Timeout] {
        for pending in [next, next.advance(Display).unwrap()] {
            let failed = pending.advance(result).unwrap();
            assert_eq!(failed.installed, Some(1));
            assert_eq!(failed.phase == ManagedPhase::Failed, result == Reject);
            assert!(failed.advance(Commit).is_none());
            assert!(failed.advance(Display).is_none());
            let retry = failed.advance(Begin).unwrap();
            assert_ne!(retry.revision, pending.revision);
        }
    }
    let claimed = live.advance(Claim).unwrap();
    assert_eq!(claimed.installed, live.installed);
    assert_ne!(claimed.revision, live.revision);
    let retired = claimed.advance(Retire).unwrap();
    assert!(retired.installed.is_none());
    assert!(retired.advance(Begin).is_none());
    assert!(retired.advance(Claim).is_none());
}

#[test]
fn invalid_version_process_state_or_exhausted_counter_cannot_be_promoted() {
    let initial = ManagedState::initial(42);
    assert!(!initial.compatible(43));
    for id in [0, 1, u32::MAX] {
        assert!(!ManagedState::initial(id).compatible(id));
    }
    let invalid = [
        ManagedState {
            version: 0,
            ..initial
        },
        ManagedState {
            phase: ManagedPhase::Live,
            ..initial
        },
        ManagedState {
            phase: ManagedPhase::Loading,
            ..initial
        },
        ManagedState {
            phase: ManagedPhase::Live,
            installed: Some(1),
            ..initial
        },
        ManagedState {
            phase: ManagedPhase::Live,
            installed: Some(0),
            ..initial
        },
    ];
    for value in invalid {
        assert!(!value.compatible(42));
        assert!(value.advance(ManagedChange::Begin).is_none());
    }
    let exhausted = ManagedState {
        revision: u64::MAX,
        ..initial
    };
    assert!(exhausted.advance(ManagedChange::Begin).is_none());
    assert!(exhausted.advance(ManagedChange::Claim).is_none());
}

#[test]
fn managed_requests_round_trip_and_legacy_load_stays_unchanged() {
    let idle = ManagedState::initial(77);
    let loading = idle.advance(ManagedChange::Begin).unwrap();
    let shown = loading.advance(ManagedChange::Display).unwrap();
    let live = shown.advance(ManagedChange::Commit).unwrap();
    let load = LoadRequest::new("fixture.mp4");
    for request in [
        ManagedRequest::Inspect,
        ManagedRequest::Claim { expected: live },
        ManagedRequest::Prepare {
            expected: live,
            targets: vec!["virtual".into()],
            load: Box::new(load.clone()),
        },
        ManagedRequest::Commit { expected: shown },
        ManagedRequest::Abort { expected: loading },
        ManagedRequest::Retire { expected: live },
    ] {
        let expected = request.reply();
        let wire = IpcRequest::Managed { request };
        let json = serde_json::to_string(&wire).unwrap();
        assert_eq!(serde_json::from_str::<IpcRequest>(&json).unwrap(), wire);
        let reply = IpcResponse::Managed {
            state: expected.unwrap_or(idle),
        };
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<IpcResponse>(&json).unwrap(), reply);
    }
    let legacy = r#"{"cmd":"load","path":"fixture.mp4"}"#;
    assert_eq!(
        serde_json::from_str::<IpcRequest>(legacy).unwrap(),
        IpcRequest::Load(LoadRequest {
            crossfade_ms: None,
            ..load
        })
    );
    let malformed = r#"{"cmd":"managed","request":{"action":"retire"}}"#;
    assert!(serde_json::from_str::<IpcRequest>(malformed).is_err());
}
