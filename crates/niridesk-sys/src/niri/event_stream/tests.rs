//! Unit tests for `niri::event_stream` parser and `NiriLiveState` invariants.
//!
//! Uses synthetic `niri-ipc 26.4.0` JSON fixtures only; never touches `$NIRI_SOCKET` or host state.

use super::super::models::{
    NiriCastKind, NiriCastTarget, NiriTimestamp, NiriWindow, NiriWindowLayout, NiriWorkspace,
};
use super::{NiriEvent, NiriLiveState, WorkspaceColumnPips, parse_niri_event};

fn sample_ws(id: u64, idx: u8, output: Option<&str>, active: bool, focused: bool) -> NiriWorkspace {
    NiriWorkspace {
        id,
        idx,
        name: None,
        output: output.map(str::to_string),
        is_urgent: false,
        is_active: active,
        is_focused: focused,
        active_window_id: None,
    }
}

fn sample_win(id: u64, ws_id: u64, col: Option<usize>, focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some(format!("win-{id}")),
        app_id: Some("test.app".into()),
        pid: Some(100),
        workspace_id: Some(ws_id),
        is_focused: focused,
        is_floating: col.is_none(),
        is_urgent: false,
        layout: NiriWindowLayout {
            pos_in_scrolling_layout: col.map(|c| [c, 1]),
            ..NiriWindowLayout::default()
        },
        focus_timestamp: None,
    }
}

#[test]
fn cast_three_event_contract_and_stream_session_key_asymmetry() {
    let mut state = NiriLiveState::default();

    let init = parse_niri_event(
        r#"{"CastsChanged":{"casts":[
            {"stream_id":102,"session_id":9,"kind":"PipeWire","target":{"Nothing":{}},"is_dynamic_target":true,"is_active":false,"pid":1000,"pw_node_id":56},
            {"stream_id":101,"session_id":9,"kind":"PipeWire","target":{"Window":{"id":42}},"is_dynamic_target":true,"is_active":true,"pid":1000,"pw_node_id":55},
            {"stream_id":201,"session_id":7,"kind":"WlrScreencopy","target":{"Output":{"name":"DP-1"}},"is_dynamic_target":false,"is_active":true,"pid":1001,"pw_node_id":null},
            {"stream_id":301,"session_id":11,"kind":"FutureBackend","target":"FutureTarget","is_dynamic_target":false,"is_active":true}
        ]}}"#,
    )
    .expect("parse CastsChanged");
    assert!(matches!(init, NiriEvent::CastsChanged { .. }));
    state.apply_event(&init);

    // Sorted deterministically by (session_id, stream_id)
    let order: Vec<(u64, u64)> = state
        .casts_sorted()
        .iter()
        .map(|c| (c.session_id, c.stream_id))
        .collect();
    assert_eq!(order, vec![(7, 201), (9, 101), (9, 102), (11, 301)]);
    assert_eq!(state.casts[&301].kind, NiriCastKind::Other);
    assert_eq!(state.casts[&301].target, NiriCastTarget::Other);
    assert!(state.has_dynamic_cast());
    // Only PipeWire sessions are stoppable, deduplicated
    assert_eq!(state.stoppable_session_ids(), vec![9]);

    // CastStopped uses stream_id, NOT session_id: passing session_id 9 removes nothing.
    let wrong_key = parse_niri_event(r#"{"CastStopped":{"stream_id":9}}"#).expect("parse stop 9");
    state.apply_event(&wrong_key);
    assert_eq!(state.casts.len(), 4);

    // Passing stream_id 101 removes only stream 101; sibling stream 102 (session 9) stays.
    let stop_101 = parse_niri_event(r#"{"CastStopped":{"stream_id":101}}"#).expect("parse stop 101");
    assert_eq!(stop_101, NiriEvent::CastStopped { stream_id: 101 });
    state.apply_event(&stop_101);
    assert_eq!(state.casts.len(), 3);
    assert!(state.casts.contains_key(&102));
    assert_eq!(state.stoppable_session_ids(), vec![9]);

    // Passing session_id instead of stream_id downgrades safely to Unknown.
    let bad_stop =
        parse_niri_event(r#"{"CastStopped":{"session_id":9}}"#).expect("tolerate malformed stop");
    assert!(matches!(bad_stop, NiriEvent::Unknown(_)));

    // Upsert stream 102 clearing dynamic flag leaves other streams untouched.
    let upsert = parse_niri_event(
        r#"{"CastStartedOrChanged":{"cast":{"stream_id":102,"session_id":9,"kind":"PipeWire","target":{"Output":{"name":"DP-2"}},"is_dynamic_target":false,"is_active":true,"pid":1000,"pw_node_id":56}}}"#,
    )
    .expect("parse CastStartedOrChanged");
    state.apply_event(&upsert);
    assert!(!state.has_dynamic_cast());
    assert_eq!(
        state.casts[&102].target,
        NiriCastTarget::Output {
            name: "DP-2".into()
        }
    );
}

#[test]
fn unknown_events_malformed_payloads_and_outputs_changed_variants() {
    // Unit string and object forms of OutputsChanged both decode.
    assert_eq!(
        parse_niri_event(r#""OutputsChanged""#).expect("OutputsChanged string"),
        NiriEvent::OutputsChanged
    );
    assert_eq!(
        parse_niri_event(r#"{"OutputsChanged":{}}"#).expect("OutputsChanged object"),
        NiriEvent::OutputsChanged
    );

    // Unknown string, object, multi-key, primitives, and wrong-schema known variants -> Unknown.
    let unknown_cases = [
        r#""FutureUnitEvent""#,
        r#"{"FutureNiri27Event":{"a":1}}"#,
        r#"{"WorkspacesChanged":{"workspaces":[]},"Extra":true}"#,
        r#"{}"#,
        r#"null"#,
        r#"42"#,
        r#"[1,2]"#,
        r#"{"WindowClosed":{"id":"not-a-number"}}"#,
        r#"{"CastStartedOrChanged":{"missing":"cast"}}"#,
        r#"{"OverviewOpenedOrClosed":{"is_open":"yes"}}"#,
    ];
    for case in unknown_cases {
        let ev = parse_niri_event(case).expect("unknown case must not error");
        assert!(
            matches!(ev, NiriEvent::Unknown(_)),
            "expected Unknown for {case}, got {ev:?}"
        );
    }

    // Truly invalid JSON syntax returns Err.
    assert!(parse_niri_event("{broken json").is_err());
}

#[test]
fn multi_output_workspace_sorting_activation_and_flags() {
    let mut state = NiriLiveState::default();
    state.apply_event(&NiriEvent::WorkspacesChanged {
        workspaces: vec![
            sample_ws(2, 2, Some("HDMI-A-1"), false, false),
            sample_ws(4, 2, Some("DP-1"), false, false),
            sample_ws(1, 1, Some("HDMI-A-1"), true, false),
            sample_ws(3, 1, Some("DP-1"), true, true),
        ],
    });
    let ids: Vec<u64> = state.workspaces.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![3, 4, 1, 2]);
    assert_eq!(state.focused_workspace().map(|w| w.id), Some(3));

    // Activating ws 2 with focused=false updates only HDMI-A-1 active state.
    state.apply_event(&NiriEvent::WorkspaceActivated {
        id: 2,
        focused: false,
    });
    assert!(state.workspaces.iter().find(|w| w.id == 2).expect("ws 2").is_active);
    assert!(!state.workspaces.iter().find(|w| w.id == 1).expect("ws 1").is_active);
    assert!(state.workspaces.iter().find(|w| w.id == 3).expect("ws 3").is_focused);

    // Activating ws 2 with focused=true moves global focus while keeping DP-1's ws 3 active.
    state.apply_event(&NiriEvent::WorkspaceActivated {
        id: 2,
        focused: true,
    });
    assert!(state.workspaces.iter().find(|w| w.id == 3).expect("ws 3").is_active);
    assert!(!state.workspaces.iter().find(|w| w.id == 3).expect("ws 3").is_focused);
    assert_eq!(state.focused_workspace().map(|w| w.id), Some(2));

    state.apply_event(&NiriEvent::WorkspaceUrgencyChanged {
        id: 4,
        urgent: true,
    });
    state.apply_event(&NiriEvent::WorkspaceActiveWindowChanged {
        workspace_id: 2,
        active_window_id: Some(77),
    });
    assert!(state.workspaces.iter().find(|w| w.id == 4).expect("ws 4").is_urgent);
    assert_eq!(
        state
            .workspaces
            .iter()
            .find(|w| w.id == 2)
            .expect("ws 2")
            .active_window_id,
        Some(77)
    );
}

#[test]
fn window_focus_layout_pips_session_flags_and_reset() {
    let mut state = NiriLiveState {
        connected: true,
        ..NiriLiveState::default()
    };
    state.apply_event(&NiriEvent::WorkspacesChanged {
        workspaces: vec![sample_ws(10, 1, Some("DP-1"), true, true)],
    });
    state.apply_event(&NiriEvent::WindowsChanged {
        windows: vec![
            sample_win(1, 10, Some(1), true),
            sample_win(2, 10, Some(2), false),
            sample_win(3, 10, None, false), // floating
        ],
    });
    assert_eq!(state.focused_window().map(|w| w.id), Some(1));
    assert_eq!(
        state.workspace_column_pips(10),
        WorkspaceColumnPips {
            total_columns: 2,
            focused_column: Some(1),
        }
    );

    // Opening focused window 4 clears focus from window 1.
    state.apply_event(&NiriEvent::WindowOpenedOrChanged {
        window: sample_win(4, 10, Some(3), true),
    });
    assert_eq!(state.focused_window_id, Some(4));
    assert!(!state.windows[&1].is_focused);

    // Updating window 4 with is_focused=false clears focused_window_id.
    state.apply_event(&NiriEvent::WindowOpenedOrChanged {
        window: sample_win(4, 10, Some(3), false),
    });
    assert_eq!(state.focused_window_id, None);

    // Explicit focus, urgency, timestamp, and layout updates.
    state.apply_event(&NiriEvent::WindowFocusChanged { id: Some(2) });
    assert_eq!(state.focused_window().map(|w| w.id), Some(2));
    state.apply_event(&NiriEvent::WindowUrgencyChanged {
        id: 2,
        urgent: true,
    });
    let ts = NiriTimestamp { secs: 42, nanos: 7 };
    state.apply_event(&NiriEvent::WindowFocusTimestampChanged {
        id: 2,
        focus_timestamp: Some(ts),
    });
    state.apply_event(&NiriEvent::WindowLayoutsChanged {
        changes: vec![(
            2,
            NiriWindowLayout {
                pos_in_scrolling_layout: Some([4, 1]),
                ..NiriWindowLayout::default()
            },
        )],
    });
    assert!(state.windows[&2].is_urgent);
    assert_eq!(state.windows[&2].focus_timestamp, Some(ts));
    assert_eq!(
        state.workspace_column_pips(10),
        WorkspaceColumnPips {
            total_columns: 4,
            focused_column: Some(4),
        }
    );

    // Closing focused window clears focused_window_id and matching workspace active_window_id.
    state.apply_event(&NiriEvent::WorkspaceActiveWindowChanged {
        workspace_id: 10,
        active_window_id: Some(2),
    });
    state.apply_event(&NiriEvent::WindowClosed { id: 2 });
    assert_eq!(state.focused_window_id, None);
    assert_eq!(state.workspaces[0].active_window_id, None);

    // Keyboard, overview, config, and screenshot events.
    let kbd = parse_niri_event(
        r#"{"KeyboardLayoutsChanged":{"keyboard_layouts":{"names":["US","JP"],"current_idx":0}}}"#,
    )
    .expect("parse KeyboardLayoutsChanged");
    state.apply_event(&kbd);
    let sw = parse_niri_event(r#"{"KeyboardLayoutSwitched":{"idx":1}}"#)
        .expect("parse KeyboardLayoutSwitched");
    state.apply_event(&sw);
    assert_eq!(state.keyboard_layouts.current_idx, 1);

    let ov = parse_niri_event(r#"{"OverviewOpenedOrClosed":{"is_open":true}}"#)
        .expect("parse OverviewOpenedOrClosed");
    state.apply_event(&ov);
    let cfg = parse_niri_event(r#"{"ConfigLoaded":{"failed":true}}"#).expect("parse ConfigLoaded");
    state.apply_event(&cfg);
    let shot = parse_niri_event(r#"{"ScreenshotCaptured":{"path":"/tmp/shot.png"}}"#)
        .expect("parse ScreenshotCaptured");
    assert_eq!(
        shot,
        NiriEvent::ScreenshotCaptured {
            path: Some("/tmp/shot.png".into())
        }
    );
    assert!(state.overview_open && state.last_config_failed);

    state.reset();
    assert_eq!(state, NiriLiveState::default());
}

#[test]
fn window_layout_and_logical_output_guard_non_finite_geometry() {
    use super::super::models::NiriLogicalOutput;

    let valid_log = NiriLogicalOutput {
        x: 0,
        y: 0,
        width: 3072,
        height: 1728,
        scale: 1.25,
        transform: "Normal".into(),
    };
    assert!(valid_log.has_valid_geometry());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0] {
        let mut log = valid_log.clone();
        log.scale = bad;
        assert!(!log.has_valid_geometry());
    }
    let mut zero_dim = valid_log;
    zero_dim.width = 0;
    assert!(!zero_dim.has_valid_geometry());

    let mut state = NiriLiveState::default();
    let mut win = sample_win(7, 1, Some(1), true);
    win.layout = NiriWindowLayout {
        pos_in_scrolling_layout: Some([1, 1]),
        tile_size: [f64::NAN, -50.0],
        window_size: [-10, 800],
        tile_pos_in_workspace_view: Some([f64::INFINITY, 10.0]),
        window_offset_in_tile: [f64::NEG_INFINITY, -12.5],
    };
    state.apply_event(&NiriEvent::WindowsChanged { windows: vec![win] });
    let stored = &state.windows[&7].layout;
    assert_eq!(stored.tile_size, [0.0, 0.0]);
    assert_eq!(stored.window_size, [0, 800]);
    assert_eq!(stored.tile_pos_in_workspace_view, None);
    assert_eq!(stored.window_offset_in_tile, [0.0, -12.5]);
}
