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
    // Stream 102 is inactive (`is_active: false`), so session 9 is no longer stoppable.
    assert!(state.stoppable_session_ids().is_empty());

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

const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{3000}',
];

fn all_c0_c1_controls_65() -> Vec<char> {
    (0x00u8..=0x1Fu8)
        .chain(0x7Fu8..=0x9Fu8)
        .map(char::from)
        .collect()
}

#[test]
fn parser_unicode_bidi_controls_whitespace_and_numeric_boundaries() {
    // Escaped C0 controls, raw DEL/C1, 17 Bidi, and 18 non-control Unicode WS inside JSON strings
    // all decode cleanly without panicking; unescaped C0 syntax errors return Err.
    let controls = all_c0_c1_controls_65();
    assert_eq!(controls.len(), 65);
    for ch in BIDI_17 {
        let line = format!(r#"{{"ScreenshotCaptured":{{"path":"a{ch}b"}}}}"#);
        let ev = parse_niri_event(&line).expect("bidi json string");
        assert_eq!(ev, NiriEvent::ScreenshotCaptured { path: Some(format!("a{ch}b")) });
    }
    for ch in controls {
        let code = ch as u32;
        if code <= 0x1F {
            let raw_line = format!(r#"{{"ScreenshotCaptured":{{"path":"a{ch}b"}}}}"#);
            assert!(parse_niri_event(&raw_line).is_err(), "unescaped C0 U+{code:04X}");
            let esc_line = format!(r#"{{"ScreenshotCaptured":{{"path":"a\u{code:04x}b"}}}}"#);
            assert!(matches!(
                parse_niri_event(&esc_line).expect("escaped C0"),
                NiriEvent::ScreenshotCaptured { path: Some(_) }
            ));
        } else {
            let line = format!(r#"{{"ScreenshotCaptured":{{"path":"a{ch}b"}}}}"#);
            assert_eq!(
                parse_niri_event(&line).expect("DEL/C1 json string"),
                NiriEvent::ScreenshotCaptured { path: Some(format!("a{ch}b")) }
            );
        }
    }
    for ch in UNICODE_WS_18 {
        let inside = format!(r#"{{"ScreenshotCaptured":{{"path":"x{ch}y"}}}}"#);
        assert_eq!(
            parse_niri_event(&inside).expect("unicode ws inside string"),
            NiriEvent::ScreenshotCaptured { path: Some(format!("x{ch}y")) }
        );
        // Outside strings, RFC 8259 JSON forbids non-ASCII whitespace.
        let outside = format!(r#"{ch}"OutputsChanged""#);
        assert!(parse_niri_event(&outside).is_err(), "RFC 8259 rejects U+{:04X}", ch as u32);
    }

    // Integer boundaries: MAX decodes, overflow / negative values downgrade safely to Unknown.
    assert_eq!(
        parse_niri_event(&format!(r#"{{"CastStopped":{{"stream_id":{}}}}}"#, u64::MAX)).expect("u64 max"),
        NiriEvent::CastStopped { stream_id: u64::MAX }
    );
    assert_eq!(
        parse_niri_event(r#"{"KeyboardLayoutSwitched":{"idx":255}}"#).expect("u8 max"),
        NiriEvent::KeyboardLayoutSwitched { idx: u8::MAX }
    );
    assert_eq!(
        parse_niri_event(&format!(
            r#"{{"WindowFocusTimestampChanged":{{"id":{},"focus_timestamp":{{"secs":{},"nanos":{}}}}}}}"#,
            u64::MAX,
            u64::MAX,
            u32::MAX
        ))
        .expect("timestamp max"),
        NiriEvent::WindowFocusTimestampChanged {
            id: u64::MAX,
            focus_timestamp: Some(NiriTimestamp {
                secs: u64::MAX,
                nanos: u32::MAX,
            }),
        }
    );
    for overflow in [
        r#"{"CastStopped":{"stream_id":18446744073709551616}}"#,
        r#"{"CastStopped":{"stream_id":-1}}"#,
        r#"{"KeyboardLayoutSwitched":{"idx":256}}"#,
        r#"{"KeyboardLayoutSwitched":{"idx":-1}}"#,
        r#"{"WindowFocusTimestampChanged":{"id":1,"focus_timestamp":{"secs":0,"nanos":4294967296}}}"#,
        r#"{"WorkspaceActivated":{"id":1,"focused":1}}"#,
    ] {
        assert!(
            matches!(parse_niri_event(overflow).expect("overflow -> Unknown"), NiriEvent::Unknown(_)),
            "expected Unknown for {overflow}"
        );
    }

    // Empty / whitespace-only / truncated / trailing-garbage inputs return Err.
    for bad in ["", "   \n\t ", "{", r#""OutputsChanged" trailing"#] {
        assert!(parse_niri_event(bad).is_err(), "expected Err for {bad:?}");
    }

    // Valid Niri `{"outputs": {...}}` map payloads decode to `OutputsChanged`; invalid or
    // unexpected keys/types downgrade safely to `NiriEvent::Unknown`.
    for ok_outputs in [
        r#"{"OutputsChanged":{"outputs":{}}}"#,
        r#"{"OutputsChanged":{"outputs":{"DP-1":{"name":"DP-1"}}}}"#,
    ] {
        assert_eq!(
            parse_niri_event(ok_outputs).expect("valid OutputsChanged"),
            NiriEvent::OutputsChanged,
            "expected OutputsChanged for {ok_outputs}"
        );
    }
    for bad_outputs in [
        r#"{"OutputsChanged":{"unexpected":123}}"#,
        r#"{"OutputsChanged":{"outputs":{},"unexpected":123}}"#,
        r#"{"OutputsChanged":{"outputs":[]}}"#,
        r#"{"OutputsChanged":{"outputs":null}}"#,
        r#"{"OutputsChanged":null}"#,
        r#"{"OutputsChanged":123}"#,
    ] {
        assert!(
            matches!(
                parse_niri_event(bad_outputs).expect("bad OutputsChanged -> Unknown"),
                NiriEvent::Unknown(_)
            ),
            "expected Unknown for {bad_outputs}"
        );
    }
}

#[test]
fn state_edge_cases_unknown_targets_fallbacks_and_noops() {
    let mut state = NiriLiveState::default();
    assert_eq!(state.focused_window(), None);
    assert_eq!(state.focused_workspace(), None);
    assert_eq!(state.workspace_column_pips(999), WorkspaceColumnPips::default());
    assert!(state.casts_sorted().is_empty());
    assert!(state.stoppable_session_ids().is_empty());
    assert!(!state.has_dynamic_cast());

    // Workspaces with `output: None`, and `focused_workspace()` fallback to `is_active`.
    state.apply_event(&NiriEvent::WorkspacesChanged {
        workspaces: vec![
            sample_ws(1, 1, None, true, false),
            sample_ws(2, 2, Some("DP-1"), false, true),
        ],
    });
    assert_eq!(state.focused_workspace().map(|w| w.id), Some(2));

    // Unknown workspace activation is a safe no-op (leaves `output: None` active & global focus intact).
    let before_unknown_activate = state.clone();
    state.apply_event(&NiriEvent::WorkspaceActivated { id: 999, focused: true });
    state.apply_event(&NiriEvent::WorkspaceActivated { id: 999, focused: false });
    assert_eq!(state, before_unknown_activate);
    assert!(state.workspaces.iter().find(|w| w.id == 1).expect("ws 1").is_active);
    assert!(state.workspaces.iter().find(|w| w.id == 2).expect("ws 2").is_focused);
    assert_eq!(state.focused_workspace().map(|w| w.id), Some(2));

    // Unknown workspace/window delta events are safe no-ops.
    let snap = state.clone();
    state.apply_event(&NiriEvent::WorkspaceActiveWindowChanged {
        workspace_id: 999,
        active_window_id: Some(42),
    });
    state.apply_event(&NiriEvent::WorkspaceUrgencyChanged { id: 999, urgent: true });
    state.apply_event(&NiriEvent::WindowUrgencyChanged { id: 999, urgent: true });
    state.apply_event(&NiriEvent::WindowFocusTimestampChanged {
        id: 999,
        focus_timestamp: Some(NiriTimestamp { secs: 1, nanos: 2 }),
    });
    state.apply_event(&NiriEvent::WindowLayoutsChanged {
        changes: vec![(999, NiriWindowLayout::default())],
    });
    state.apply_event(&NiriEvent::OutputsChanged);
    state.apply_event(&NiriEvent::ScreenshotCaptured { path: None });
    state.apply_event(&NiriEvent::Unknown(serde_json::json!({"Future": 1})));
    assert_eq!(state, snap);

    // `WindowFocusChanged(Some(missing))` drops focus on existing windows; `focused_window()` is None.
    state.apply_event(&NiriEvent::WindowsChanged {
        windows: vec![
            sample_win(10, 2, Some(1), true),
            sample_win(11, 2, Some(2), false),
        ],
    });
    state.apply_event(&NiriEvent::WindowFocusChanged { id: Some(999) });
    assert_eq!(state.focused_window_id, Some(999));
    assert_eq!(state.focused_window(), None);
    assert!(!state.windows[&10].is_focused);

    // `workspace_column_pips` uses `ws.active_window_id` even when `is_focused == false`,
    // and deduplicates multiple tiled rows in the same column.
    state.apply_event(&NiriEvent::WindowsChanged {
        windows: vec![
            sample_win(10, 2, Some(2), false),
            sample_win(11, 2, Some(2), false),
            sample_win(12, 2, None, true), // floating
            sample_win(13, 1, Some(5), true), // other workspace
        ],
    });
    state.apply_event(&NiriEvent::WorkspaceActiveWindowChanged {
        workspace_id: 2,
        active_window_id: Some(11),
    });
    assert_eq!(
        state.workspace_column_pips(2),
        WorkspaceColumnPips {
            total_columns: 2,
            focused_column: Some(2),
        }
    );

    // `WindowClosed` clears matching `active_window_id` across all workspaces.
    state.apply_event(&NiriEvent::WorkspaceActiveWindowChanged {
        workspace_id: 1,
        active_window_id: Some(11),
    });
    state.apply_event(&NiriEvent::WindowClosed { id: 11 });
    assert!(state.workspaces.iter().all(|w| w.active_window_id.is_none()));

    // `CastsChanged` replaces previous entries and `stoppable_session_ids` excludes non-PipeWire.
    let copy_only = parse_niri_event(
        r#"{"CastsChanged":{"casts":[
            {"stream_id":1,"session_id":5,"kind":"WlrScreencopy","target":{"Nothing":{}},"is_dynamic_target":false,"is_active":true},
            {"stream_id":1,"session_id":6,"kind":"Other","target":{"Window":{"id":1}},"is_dynamic_target":true,"is_active":false}
        ]}}"#,
    )
    .expect("parse casts");
    state.apply_event(&copy_only);
    assert_eq!(state.casts.len(), 1);
    assert_eq!(state.casts[&1].session_id, 6);
    assert!(state.stoppable_session_ids().is_empty());
    assert!(!state.has_dynamic_cast());
    assert_eq!(state.active_cast_count(), 0);
    state.apply_event(&NiriEvent::CastsChanged { casts: vec![] });
    assert!(state.casts.is_empty());
    assert!(!state.has_dynamic_cast());
}

#[test]
fn state_filters_inactive_casts() {
    let mut state = NiriLiveState::default();
    let ev = parse_niri_event(
        r#"{"CastsChanged":{"casts":[
            {"stream_id":1,"session_id":10,"kind":"PipeWire","target":{"Output":{"name":"DP-1"}},"is_dynamic_target":true,"is_active":false},
            {"stream_id":2,"session_id":20,"kind":"WlrScreencopy","target":{"Nothing":{}},"is_dynamic_target":false,"is_active":true},
            {"stream_id":3,"session_id":30,"kind":"PipeWire","target":{"Window":{"id":7}},"is_dynamic_target":false,"is_active":true},
            {"stream_id":4,"session_id":30,"kind":"PipeWire","target":{"Window":{"id":8}},"is_dynamic_target":true,"is_active":true}
        ]}}"#,
    )
    .expect("parse casts");
    state.apply_event(&ev);
    assert_eq!(state.casts.len(), 4);
    assert_eq!(state.active_cast_count(), 3);
    assert!(state.has_dynamic_cast());
    assert_eq!(state.stoppable_session_ids(), vec![30]);

    let deactivate = parse_niri_event(
        r#"{"CastStartedOrChanged":{"cast":{"stream_id":4,"session_id":30,"kind":"PipeWire","target":{"Window":{"id":8}},"is_dynamic_target":true,"is_active":false}}}"#,
    )
    .expect("parse cast update");
    state.apply_event(&deactivate);
    assert_eq!(state.active_cast_count(), 2);
    assert!(!state.has_dynamic_cast());
    assert_eq!(state.stoppable_session_ids(), vec![30]);
}

#[test]
fn output_mode_and_layout_extreme_numeric_bounds() {
    use super::super::models::NiriOutputMode;

    assert_eq!(
        NiriOutputMode {
            width: 0,
            height: 0,
            refresh_rate: 0,
            is_preferred: false,
        }
        .refresh_hz(),
        0.0
    );
    assert_eq!(
        NiriOutputMode {
            width: 3840,
            height: 2160,
            refresh_rate: u32::MAX,
            is_preferred: true,
        }
        .refresh_hz(),
        f64::from(u32::MAX) / 1000.0
    );

    let mut layout = NiriWindowLayout {
        pos_in_scrolling_layout: Some([0, 1]),
        tile_size: [-0.0, f64::MIN_POSITIVE],
        window_size: [i32::MIN, i32::MAX],
        tile_pos_in_workspace_view: Some([f64::MIN, f64::MAX]),
        window_offset_in_tile: [-0.0, f64::MAX],
    };
    layout.sanitize_non_finite();
    assert_eq!(layout.tile_size, [0.0, f64::MIN_POSITIVE]);
    assert_eq!(layout.window_size, [0, i32::MAX]);
    assert_eq!(layout.tile_pos_in_workspace_view, Some([f64::MIN, f64::MAX]));
    assert_eq!(layout.window_offset_in_tile, [0.0, f64::MAX]);
}
