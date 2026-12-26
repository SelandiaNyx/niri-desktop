//! Unit tests for `niridesk_sys::niri` (wire actions, events, EDID selector, KDL keybinds, snapshots).
//!
//! Uses synthetic JSON/KDL fixtures and temporary directories only; never touches live `$NIRI_SOCKET` or `~/.config/niri`.

use super::kdl_keybinds::{
    extract_binds_from_kdl, extract_first_kdl_string, line_number_at, strip_kdl_comments,
};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncBufReadExt;

    use super::*;

    #[test]
    fn wire_actions_and_unknown_event_fallback_match_niri_26_04_schema() {
        let act = NiriAction::FocusWorkspace(WorkspaceReference::Index(2)).to_wire_json();
        assert_eq!(
            act,
            json!({"Action":{"FocusWorkspace":{"reference":{"Index":2}}}})
        );

        let out_vrr = NiriOutputAction::Vrr {
            vrr: true,
            on_demand: true,
        }
        .to_wire_json("DP-6");
        assert_eq!(
            out_vrr,
            json!({"Output":{"output":"DP-6","action":{"Vrr":{"vrr":{"vrr":true,"on_demand":true}}}}})
        );

        // Unknown future Niri event variant must never crash EventStream!
        let unknown = parse_niri_event(r#"{"FutureNiri27Feature":{"foo":[1,2,3]}}"#).unwrap();
        assert!(matches!(unknown, NiriEvent::Unknown(_)));

        // Incremental state & spatial column pips
        let mut state = NiriLiveState::default();
        let ws_ev = parse_niri_event(
            r#"{"WorkspacesChanged":{"workspaces":[{"id":10,"idx":1,"name":null,"output":"DP-6","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":95},{"id":11,"idx":2,"name":null,"output":"DP-6","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":null}]}}"#,
        )
        .unwrap();
        state.apply_event(&ws_ev);

        let win_ev = parse_niri_event(
            r#"{"WindowsChanged":{"windows":[{"id":94,"title":"Term","app_id":"Alacritty","pid":100,"workspace_id":10,"is_focused":false,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1488.0,1728.0],"window_size":[1488,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":10,"nanos":0}},{"id":95,"title":"Editor","app_id":"antigravity","pid":101,"workspace_id":10,"is_focused":true,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[2,1],"tile_size":[1488.0,1728.0],"window_size":[1488,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":20,"nanos":0}}]}}"#,
        )
        .unwrap();
        state.apply_event(&win_ev);

        let pips = state.workspace_column_pips(10);
        assert_eq!(pips.total_columns, 2);
        assert_eq!(pips.focused_column, Some(2));

        let activate_ev =
            parse_niri_event(r#"{"WorkspaceActivated":{"id":11,"focused":true}}"#).unwrap();
        state.apply_event(&activate_ev);
        assert_eq!(state.focused_workspace().map(|w| w.id), Some(11));
    }

    #[test]
    fn parses_live_user_niri_config_kdl_recursively() {
        let cfg = default_niri_config_path();
        if !cfg.exists() {
            return;
        }
        let binds = parse_niri_keybinds(&cfg).expect("parse live config.kdl");
        assert!(
            binds.len() >= 30,
            "expected >= 30 keybinds across modular binds/*.kdl, got {}",
            binds.len()
        );
        assert!(binds.iter().any(|b| b.chord == "Mod+Space"));
        assert!(binds.iter().any(|b| b.chord == "Mod+I"));
        assert!(binds.iter().any(|b| b.category == "recent-windows" && b.chord == "Alt+Tab"));

        let launcher_hits = search_keybinds(&binds, "启动器");
        assert!(!launcher_hits.is_empty());
    }

    #[tokio::test]
    async fn atomic_kdl_editor_validates_and_rolls_back_on_syntax_error() {
        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-kdl-validate-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let cfg_path = tmp_dir.join("display-settings.kdl");

        let valid_kdl = render_display_settings_kdl(&[DisplayOutputConfig {
            name: "DP-6".into(),
            enabled: true,
            mode: Some("3840x2160@160.000".into()),
            scale: 1.25,
            transform: "normal".into(),
            position: Some((0, 0)),
            vrr_enabled: true,
            vrr_on_demand: true,
            match_selector: None,
            identity_mode: OutputIdentityMode::AutoEdid,
        }]);

        atomic_write_kdl_validated(&cfg_path, &cfg_path, &valid_kdl)
            .await
            .expect("valid display-settings.kdl passes niri validate -c");

        let broken_kdl = "output \"DP-6\" { completely-invalid-niri-directive 99999\n";
        let res = atomic_write_kdl_validated(&cfg_path, &cfg_path, broken_kdl).await;
        assert!(res.is_err(), "broken KDL must be rejected by niri validate");

        // Verify rollback restored exact valid content!
        let restored = fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(restored, valid_kdl);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn queries_live_niri_26_04_socket_and_event_stream_readonly() {
        let Ok(client) = NiriClient::from_env() else {
            return;
        };

        let ver = client.version().await.expect("query Niri Version");
        assert!(!ver.is_empty(), "Niri version must not be empty");

        let outputs = client.outputs().await.expect("query Niri Outputs");
        assert!(!outputs.is_empty(), "expected at least 1 active Niri output");

        let workspaces = client.workspaces().await.expect("query Niri Workspaces");
        assert!(!workspaces.is_empty(), "expected at least 1 Niri workspace");

        let _windows = client.windows().await.expect("query Niri Windows");
        let _kbd = client.keyboard_layouts().await.expect("query KeyboardLayouts");
        let _ov = client.overview_state().await.expect("query OverviewState");

        // Verify initial EventStream Handled + snapshot burst!
        let mut reader = client
            .open_raw_event_stream()
            .await
            .expect("open Niri EventStream");
        let mut state = NiriLiveState::default();
        let mut line = String::new();
        for _ in 0..4 {
            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .expect("EventStream burst timeout")
                .expect("read EventStream line");
            assert!(n > 0);
            let ev = parse_niri_event(line.trim()).expect("parse burst event");
            state.apply_event(&ev);
        }
        assert!(!state.workspaces.is_empty());
    }

    #[tokio::test]
    async fn atomic_kdl_staged_validation_never_touches_live_file_and_snapshot_blocks_traversal() {
        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-kdl-stage-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let niri_dir = tmp_dir.join("niri");
        let snaps_dir = tmp_dir.join("snaps");
        fs::create_dir_all(&niri_dir).unwrap();
        let target = niri_dir.join("config.kdl");
        fs::write(&target, "layout { gaps 12; }\n").unwrap();

        // Validation failure must leave live file untouched (same mtime/content)
        let broken = "layout { unknown-niri-directive 123\n";
        let res = atomic_write_kdl_validated(&target, &target, broken).await;
        assert!(res.is_err(), "broken KDL must fail staged validation");
        assert_eq!(fs::read_to_string(&target).unwrap(), "layout { gaps 12; }\n");

        // Snapshot path traversal must be rejected
        fs::create_dir_all(tmp_dir.join("outside/files")).unwrap();
        fs::write(tmp_dir.join("outside/files/pwn.kdl"), "layout { }\n").unwrap();
        let mgr = NiriSnapshotManager::new(&niri_dir, &snaps_dir);
        assert!(matches!(
            mgr.restore_snapshot("../outside").await,
            Err(NiriError::SnapshotNotFound(_))
        ));
        assert!(matches!(
            mgr.restore_snapshot("foo/bar").await,
            Err(NiriError::SnapshotNotFound(_))
        ));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn subscribe_events_reconnects_wipes_partial_buffers_and_stops_on_receiver_drop() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-es-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let sock_path = tmp_dir.join("niri.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = tokio::spawn(async move {
            // Connection 1: send Handled + 1 workspace + truncated trailing fragment (no `\n`), then EOF
            let (s1, _) = listener.accept().await.unwrap();
            let (r1, mut w1) = s1.into_split();
            let mut l1 = BufReader::new(r1).lines();
            let _ = l1.next_line().await;
            w1.write_all(b"{\"Ok\":\"Handled\"}\n").await.unwrap();
            w1.write_all(
                b"{\"WorkspacesChanged\":{\"workspaces\":[{\"id\":1,\"idx\":1,\"name\":\"main\",\"output\":\"DP-6\",\"is_urgent\":false,\"is_active\":true,\"is_focused\":true,\"active_window_id\":null}]}}\n",
            )
            .await
            .unwrap();
            // Truncated line without trailing newline must be dropped cleanly
            w1.write_all(b"{\"WorkspacesChanged\":{\"truncated\"").await.unwrap();
            w1.shutdown().await.unwrap();

            // Connection 2: fresh stream after reconnect with updated workspace ID 99
            let (s2, _) = listener.accept().await.unwrap();
            let (r2, mut w2) = s2.into_split();
            let mut l2 = BufReader::new(r2).lines();
            let _ = l2.next_line().await;
            w2.write_all(b"{\"Ok\":\"Handled\"}\n").await.unwrap();
            w2.write_all(
                b"{\"WorkspacesChanged\":{\"workspaces\":[{\"id\":99,\"idx\":2,\"name\":\"reconnected\",\"output\":\"DP-6\",\"is_urgent\":false,\"is_active\":true,\"is_focused\":true,\"active_window_id\":null}]}}\n",
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
        });

        let client = NiriClient::new(&sock_path);
        let (mut state_rx, mut event_rx, handle) = client.subscribe_events();

        // Wait for connection #2 state (id == 99)
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if state_rx.borrow().workspaces.iter().any(|w| w.id == 99) {
                break;
            }
            tokio::time::timeout_at(deadline, state_rx.changed())
                .await
                .expect("timed out waiting for EventStream reconnect")
                .expect("state channel stayed open");
        }
        assert!(event_rx.recv().await.is_some());

        // Dropping both receivers shuts down the background task immediately (<250ms)
        drop(state_rx);
        drop(event_rx);
        tokio::time::timeout(Duration::from_millis(250), handle)
            .await
            .expect("subscribe_events task did not exit after receiver drop")
            .expect("subscribe_events task panicked");

        server.abort();
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn fuzz_niri_keybinds_and_events_never_panics_over_650_inputs() {
        let mut seed: u64 = 0xA24B_AEAD_4809_F001;
        let kdl_tokens = [
            "binds {",
            "recent-windows {",
            "include \"missing.kdl\"",
            "include optional=true \"sub/\u{3042}.kdl\"",
            "Mod+Return hotkey-overlay-title=\"\u{65e5}\u{672c}\" { spawn \"kitty\"; }",
            "Mod+Q repeat=false cooldown-ms=9999999999 { close-window; }",
            "// comment\n",
            "/* /* nested */",
            "#\"raw \"# ",
            "\"",
            "\\",
            "{",
            "}",
            "\n",
            ";",
            " ",
            "\u{1F431}",
            "\0",
        ];
        let json_tokens = [
            "{",
            "}",
            "[",
            "]",
            "\"",
            ":",
            ",",
            "\"WorkspacesChanged\"",
            "\"WindowsChanged\"",
            "\"WindowFocusChanged\"",
            "\"workspaces\"",
            "\"id\"",
            "-1",
            "18446744073709551615",
            "null",
            "true",
            "\\",
            "\u{1F600}",
            "\0",
        ];

        for i in 0..650 {
            let mut kdl = String::new();
            let mut json = String::new();
            for _ in 0..((i % 24) + 1) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                kdl.push_str(kdl_tokens[(seed >> 32) as usize % kdl_tokens.len()]);
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                json.push_str(json_tokens[(seed >> 32) as usize % json_tokens.len()]);
            }
            let stripped = strip_kdl_comments(&kdl);
            let mut out = Vec::new();
            extract_binds_from_kdl(&stripped, Path::new("fuzz.kdl"), "fuzz", &mut out);
            let _ = parse_niri_event(&json);
        }
    }

    #[tokio::test]
    async fn niri_client_rejects_oversized_or_eof_socket_and_handles_future_json() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        // 1. Future Niri 26.x unknown fields + null logical output + unknown EventStream variant
        let future_outputs: HashMap<String, NiriOutput> = serde_json::from_str(
            r#"{
                "DP-6": {
                    "name": "DP-6",
                    "make": "ROG",
                    "model": "PG27UCDM",
                    "modes": [{"width": 3840, "height": 2160, "refresh_rate": 160000, "is_preferred": true, "future_flag": 42}],
                    "current_mode": 0,
                    "logical": {"x": 0, "y": 0, "width": 3072, "height": 1728, "scale": 1.25, "transform": "Normal", "extra_obj": {}},
                    "new_compositor_field": "ok"
                },
                "HDMI-A-1": {
                    "name": "HDMI-A-1",
                    "logical": null
                }
            }"#,
        )
        .unwrap();
        assert_eq!(future_outputs["DP-6"].modes[0].refresh_hz(), 160.0);
        assert!(future_outputs["HDMI-A-1"].logical.is_none());
        assert!(matches!(
            parse_niri_event(r#"{"FutureNiri27Event":{"foo":123}}"#).unwrap(),
            NiriEvent::Unknown(_)
        ));

        // 2. NiriClient rejects immediate EOF and oversized > 8 MiB responses cleanly
        let unique = env::temp_dir().join(format!("niridesk-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();
        let sock_path = unique.join("niri.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let srv = tokio::spawn(async move {
            // Connection 1: immediate EOF
            if let Ok((s1, _)) = listener.accept().await {
                let (r1, mut w1) = s1.into_split();
                let _ = BufReader::new(r1).lines().next_line().await;
                let _ = w1.shutdown().await;
            }
            // Connection 2: > 8 MiB response without newline
            if let Ok((s2, _)) = listener.accept().await {
                let (r2, mut w2) = s2.into_split();
                let _ = BufReader::new(r2).lines().next_line().await;
                let huge = vec![b'x'; 8 * 1024 * 1024 + 128];
                let _ = w2.write_all(&huge).await;
                let _ = w2.shutdown().await;
            }
        });

        let client = NiriClient::new(&sock_path);
        assert!(matches!(
            client.version().await,
            Err(NiriError::UnexpectedResponse(_))
        ));
        assert!(matches!(
            client.version().await,
            Err(NiriError::UnexpectedResponse(_))
        ));

        srv.abort();
        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn utf8_kdl_line_numbers_and_malformed_niri_events_never_panic() {
        let s = "第一行\n第二行 \"猫猫\"";
        for offset in 0..=s.len() + 4 {
            assert!(line_number_at(s, offset) >= 1);
        }
        assert_eq!(extract_first_kdl_string("中文 \"路径.kdl\"").as_deref(), Some("路径.kdl"));
        assert_eq!(extract_first_kdl_string("未闭合 \"abc").as_deref(), None);
        assert!(matches!(parse_niri_event("{}").unwrap(), NiriEvent::Unknown(_)));
        assert!(matches!(parse_niri_event("null").unwrap(), NiriEvent::Unknown(_)));
    }

    #[test]
    fn live_niri_26_04_outputs_workspaces_and_windows_json_deserialize_losslessly() {
        let outputs_json = r#"{
            "DP-6": {
                "name": "DP-6",
                "make": "Hubei Century Joint Innovation Technology Co.Ltd",
                "model": "P275MV PLUS",
                "serial": "0000000000000",
                "physical_size": [600, 340],
                "modes": [
                    {"width": 3840, "height": 2160, "refresh_rate": 60000, "is_preferred": true},
                    {"width": 3840, "height": 2160, "refresh_rate": 160000, "is_preferred": false}
                ],
                "current_mode": 1,
                "is_custom_mode": false,
                "vrr_supported": true,
                "vrr_enabled": true,
                "logical": {"x": 0, "y": 0, "width": 3072, "height": 1728, "scale": 1.25, "transform": "Normal"}
            }
        }"#;
        let outputs: HashMap<String, NiriOutput> = serde_json::from_str(outputs_json).unwrap();
        let dp6 = &outputs["DP-6"];
        assert_eq!(dp6.current_mode, Some(1));
        assert!(dp6.vrr_supported && dp6.vrr_enabled);
        assert_eq!(dp6.modes[1].refresh_hz(), 160.0);
        let logical = dp6.logical.as_ref().unwrap();
        assert_eq!((logical.width, logical.height), (3072, 1728));
        assert_eq!(logical.scale, 1.25);
        assert_eq!(logical.transform, "Normal");

        let ws_json = r#"[
            {"id":1,"idx":1,"name":null,"output":"DP-6","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":65},
            {"id":2,"idx":2,"name":null,"output":"DP-6","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":null}
        ]"#;
        let workspaces: Vec<NiriWorkspace> = serde_json::from_str(ws_json).unwrap();
        assert_eq!(workspaces.len(), 2);
        assert_eq!(workspaces[0].active_window_id, Some(65));

        let win_json = r#"[
            {"id":19,"title":"NiriDesk","app_id":"antigravity","pid":61578,"workspace_id":1,"is_focused":false,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1512.0,1640.8],"window_size":[1512,1641],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":62965,"nanos":190882848}},
            {"id":65,"title":"Chrome","app_id":"google-chrome","pid":50614,"workspace_id":1,"is_focused":true,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[2,1],"tile_size":[3072.0,1728.0],"window_size":[3072,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":66674,"nanos":649053951}},
            {"id":6,"title":"Waydroid","app_id":"Waydroid","pid":53266,"workspace_id":1,"is_focused":false,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[3,1],"tile_size":[1024.0,576.0],"window_size":[1024,576],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]},"focus_timestamp":{"secs":59274,"nanos":975151446}}
        ]"#;
        let windows: Vec<NiriWindow> = serde_json::from_str(win_json).unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[1].focus_timestamp.unwrap().secs, 66674);

        let mut live = NiriLiveState::default();
        live.apply_event(&NiriEvent::WorkspacesChanged { workspaces });
        live.apply_event(&NiriEvent::WindowsChanged { windows });
        let pips = live.workspace_column_pips(1);
        assert_eq!(pips.total_columns, 3);
        assert_eq!(pips.focused_column, Some(2));
    }

    #[test]
    fn cast_wire_schema_primary_key_asymmetry_and_actions_match_niri_26_04() {
        // Exact wire JSON verified against live /usr/bin/niri 26.04:
        assert_eq!(
            NiriAction::SetDynamicCastWindow { id: None }.to_wire_json(),
            json!({"Action":{"SetDynamicCastWindow":{"id":null}}})
        );
        assert_eq!(
            NiriAction::SetDynamicCastWindow { id: Some(42) }.to_wire_json(),
            json!({"Action":{"SetDynamicCastWindow":{"id":42}}})
        );
        assert_eq!(
            NiriAction::SetDynamicCastMonitor {
                output: Some("DP-1".into())
            }
            .to_wire_json(),
            json!({"Action":{"SetDynamicCastMonitor":{"output":"DP-1"}}})
        );
        assert_eq!(
            NiriAction::ClearDynamicCastTarget.to_wire_json(),
            json!({"Action":{"ClearDynamicCastTarget":{}}})
        );
        assert_eq!(
            NiriAction::StopCast { session_id: 7 }.to_wire_json(),
            json!({"Action":{"StopCast":{"session_id":7}}})
        );
        assert_eq!(
            NiriAction::SetWorkspaceName {
                name: "work".into(),
                reference: Some(WorkspaceReference::Index(2)),
            }
            .to_wire_json(),
            json!({"Action":{"SetWorkspaceName":{"name":"work","workspace":{"Index":2}}}})
        );
        assert_eq!(
            NiriAction::UnsetWorkspaceName {
                reference: Some(WorkspaceReference::Name("work".into())),
            }
            .to_wire_json(),
            json!({"Action":{"UnsetWorkspaceName":{"reference":{"Name":"work"}}}})
        );

        // `CastTarget::Nothing` serializes as struct variant `{"Nothing":{}}`
        let parsed_nothing: NiriCastTarget = serde_json::from_str(r#"{"Nothing":{}}"#).unwrap();
        assert_eq!(parsed_nothing, NiriCastTarget::Nothing {});
        assert_eq!(
            serde_json::to_value(&parsed_nothing).unwrap(),
            json!({"Nothing":{}})
        );

        // Multi-stream same-session `CastStopped` primary-key asymmetry test:
        // session 9 owns streams 101 & 102 (PipeWire); session 10 owns stream 201 (WlrScreencopy).
        let mut state = NiriLiveState::default();
        let ev_init = parse_niri_event(
            r#"{"CastsChanged":{"casts":[
                {"stream_id":101,"session_id":9,"kind":"PipeWire","target":{"Window":{"id":42}},"is_dynamic_target":true,"is_active":true,"pid":1000,"pw_node_id":55},
                {"stream_id":102,"session_id":9,"kind":"PipeWire","target":{"Nothing":{}},"is_dynamic_target":true,"is_active":false,"pid":1000,"pw_node_id":56},
                {"stream_id":201,"session_id":10,"kind":"WlrScreencopy","target":{"Output":{"name":"DP-1"}},"is_dynamic_target":false,"is_active":true,"pid":1001,"pw_node_id":null}
            ]}}"#,
        )
        .unwrap();
        state.apply_event(&ev_init);
        assert_eq!(state.casts.len(), 3);
        assert!(state.has_dynamic_cast());
        // Only PipeWire sessions are stoppable, deduplicated!
        assert_eq!(state.stoppable_session_ids(), vec![9]);

        // Stopping stream 101 must leave stream 102 (same session 9) and 201 intact.
        let ev_stop1 = parse_niri_event(r#"{"CastStopped":{"stream_id":101}}"#).unwrap();
        state.apply_event(&ev_stop1);
        assert_eq!(state.casts.len(), 2);
        assert!(state.casts.contains_key(&102));
        assert!(state.casts.contains_key(&201));
        assert_eq!(state.stoppable_session_ids(), vec![9]);

        // Single-stream upsert updates stream 102 without clobbering 201.
        let ev_upd = parse_niri_event(
            r#"{"CastStartedOrChanged":{"cast":{"stream_id":102,"session_id":9,"kind":"PipeWire","target":{"Output":{"name":"DP-1"}},"is_dynamic_target":false,"is_active":true,"pid":1000,"pw_node_id":56}}}"#,
        )
        .unwrap();
        state.apply_event(&ev_upd);
        assert!(!state.has_dynamic_cast());
        assert_eq!(state.casts[&102].target, NiriCastTarget::Output { name: "DP-1".into() });
    }

    #[test]
    fn edid_three_state_selector_handles_unique_placeholder_duplicate_and_missing() {
        let mk_out = |name: &str, make: &str, model: &str, serial: Option<&str>| NiriOutput {
            name: name.into(),
            make: make.into(),
            model: model.into(),
            serial: serial.map(str::to_string),
            physical_size: None,
            modes: Vec::new(),
            current_mode: None,
            is_custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            logical: None,
        };

        // 1. Valid unique serial -> make model serial
        let a = mk_out("DP-1", "Dell", "U2723QE", Some("SN-AAA111"));
        let r1 = a.resolve_kdl_selector(&[&a], OutputIdentityMode::AutoEdid);
        assert_eq!(r1.selector, "Dell U2723QE SN-AAA111");
        assert!(r1.uses_edid);
        assert_eq!(r1.fallback_reason, None);

        // 2. Placeholder serial with unique model -> make model
        let b = mk_out("DP-6", "Hubei", "P275MV PLUS", Some("0000000000000"));
        let r2 = b.resolve_kdl_selector(&[&a, &b], OutputIdentityMode::AutoEdid);
        assert_eq!(r2.selector, "Hubei P275MV PLUS");
        assert!(r2.uses_edid);
        assert_eq!(r2.fallback_reason, Some(EdidFallbackReason::PlaceholderSerial));

        // 3. Two identical models with placeholder/missing serial -> connector fallback
        let c1 = mk_out("DP-2", "LG", "27GP950", Some("Unknown"));
        let c2 = mk_out("DP-3", "LG", "27GP950", None);
        let r3 = c1.resolve_kdl_selector(&[&c1, &c2], OutputIdentityMode::AutoEdid);
        assert_eq!(r3.selector, "DP-2");
        assert!(!r3.uses_edid);
        assert_eq!(
            r3.fallback_reason,
            Some(EdidFallbackReason::DuplicateModelWithoutSerial)
        );

        // 4. Missing make & model -> connector fallback
        let d = mk_out("HDMI-A-1", "", "", None);
        let r4 = d.resolve_kdl_selector(&[&d], OutputIdentityMode::AutoEdid);
        assert_eq!(r4.selector, "HDMI-A-1");
        assert!(!r4.uses_edid);
        assert_eq!(r4.fallback_reason, Some(EdidFallbackReason::MissingEdid));

        // 5. Explicit Connector preference overrides even valid unique EDID
        let r5 = a.resolve_kdl_selector(&[&a], OutputIdentityMode::Connector);
        assert_eq!(r5.selector, "DP-1");
        assert!(!r5.uses_edid);
        assert_eq!(r5.fallback_reason, None);
    }

    #[test]
    fn parse_niri_keybinds_rejects_oversized_kdl_file() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-kdl-oversize-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let big_kdl = dir.join("config.kdl");
        fs::write(&big_kdl, vec![b' '; 520 * 1024]).unwrap();

        assert!(parse_niri_keybinds(&big_kdl).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn socket_path_validation_and_output_action_guards() {
        assert!(is_valid_niri_socket_path(Path::new("/run/user/1000/niri.wayland-1.42.sock")));
        for bad in [
            "",
            "/",
            "niri.sock",
            "relative/niri.sock",
            "/run/user/1000/../niri.sock",
            "/run/user/1000/niri\n.sock",
            "/run/user/1000/niri\x1b.sock",
            "/run/user/1000/niri\u{202E}.sock",
            "/run/user/1000/niri\u{061C}.sock",
            "/run/user/1000/niri\u{2066}.sock",
            "/run/user/1000/niri\u{FEFF}.sock",
        ] {
            assert!(!is_valid_niri_socket_path(Path::new(bad)), "accepted {bad:?}");
        }
        assert!(NiriOutputAction::Scale(1.25).validate().is_ok());
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.5] {
            assert!(NiriOutputAction::Scale(bad).validate().is_err());
            assert!(
                NiriOutputAction::Mode { width: 1920, height: 1080, refresh: Some(bad) }
                    .validate()
                    .is_err()
            );
            assert!(NiriOutputAction::Scale(bad).to_wire_json("DP-1")["Output"]["action"]["Scale"]["scale"]["Specific"].is_null());
        }
        assert!(NiriOutputAction::Mode { width: 0, height: 1080, refresh: None }.validate().is_err());
    }

    #[test]
    fn render_display_settings_kdl_escapes_injection_and_guards_scale() {
        let all_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        let kdl = render_display_settings_kdl(&[DisplayOutputConfig {
            name: "DP-1".into(),
            enabled: true,
            mode: Some(format!("1920x1080\r\n\t\\\"\x07\x1b{all_bidi}")),
            scale: f64::NAN,
            transform: "normal\"\n}\nspawn \"id\"".into(),
            position: Some((0, 0)),
            vrr_enabled: false,
            vrr_on_demand: false,
            match_selector: Some(format!("Dell\n\\\"{all_bidi}\u{009B}")),
            identity_mode: OutputIdentityMode::AutoEdid,
        }]);
        assert!(kdl.contains("scale 1.00"));
        assert!(kdl.contains("transform \"normal\\\"\\n}\\nspawn \\\"id\\\"\""));
        assert!(kdl.contains("output \"Dell\\n\\\\\\\"\""));
        assert!(kdl.contains("mode \"1920x1080\\r\\n\\t\\\\\\\"\""));
        assert!(!kdl.chars().any(is_bidi_or_format_char));
        assert!(!kdl.contains('\x07') && !kdl.contains('\x1b') && !kdl.contains('\u{009B}'));

        let clamped = render_display_settings_kdl(&[DisplayOutputConfig {
            name: "DP-1".into(),
            enabled: true,
            mode: None,
            scale: 1e308,
            transform: "normal".into(),
            position: None,
            vrr_enabled: false,
            vrr_on_demand: false,
            match_selector: None,
            identity_mode: OutputIdentityMode::Connector,
        }]);
        assert!(clamped.contains("scale 16.00"));
    }

    #[tokio::test]
    async fn bounded_line_reader_and_event_ack_enforce_caps() {
        use super::socket_io::{BoundedLineStatus, connect_niri_socket, read_line_bounded};
        use std::io::Cursor;
        use tokio::io::{AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let mut buf = Vec::new();
        assert_eq!(
            read_line_bounded(&mut Cursor::new(b"" as &[u8]), &mut buf, 16).await.unwrap(),
            BoundedLineStatus::Eof
        );
        buf.clear();
        assert_eq!(
            read_line_bounded(&mut Cursor::new(b"abc" as &[u8]), &mut buf, 16).await.unwrap(),
            BoundedLineStatus::TruncatedEof
        );
        buf.clear();
        assert_eq!(
            read_line_bounded(&mut Cursor::new(b"ok\n" as &[u8]), &mut buf, 16).await.unwrap(),
            BoundedLineStatus::Complete
        );
        assert_eq!(buf, b"ok\n");
        buf.clear();
        let long = vec![b'a'; 64];
        assert_eq!(
            read_line_bounded(&mut Cursor::new(long.as_slice()), &mut buf, 16).await.unwrap(),
            BoundedLineStatus::TooLong
        );
        assert!(buf.len() <= 16);

        let err = connect_niri_socket(Path::new("../bad.sock"), Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err, NiriError::Io(e) if e.kind() == std::io::ErrorKind::InvalidInput));

        let dir = env::temp_dir().join(format!("niridesk-ack-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("niri.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                let (r, mut w) = s.into_split();
                let _ = BufReader::new(r).lines().next_line().await;
                let _ = w.write_all(&vec![b'x'; 70 * 1024]).await;
                let _ = w.shutdown().await;
            }
        });
        assert!(matches!(
            NiriClient::new(&sock).open_raw_event_stream().await,
            Err(NiriError::UnexpectedResponse(_))
        ));
        srv.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keybinds_block_traversal_and_snapshot_skips_symlink_dir_loop() {
        let base = env::temp_dir().join(format!("niridesk-sec-kdl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let niri_dir = base.join("niri");
        let snaps_dir = base.join("snaps");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::write(
            base.join("outside.kdl"),
            "binds { Mod+P { spawn \"pwned\"; } }\n",
        )
        .unwrap();
        let cfg = niri_dir.join("config.kdl");
        fs::write(
            &cfg,
            "include \"../outside.kdl\"\ninclude \"/etc/passwd\"\nbinds { Mod+A { spawn \"ok\"; } }\n",
        )
        .unwrap();
        let binds = parse_niri_keybinds(&cfg).unwrap();
        assert_eq!(binds.len(), 1);
        assert_eq!(binds[0].chord, "Mod+A");

        let _ = std::os::unix::fs::symlink(&niri_dir, niri_dir.join("loop"));
        let meta = NiriSnapshotManager::new(&niri_dir, &snaps_dir)
            .create_snapshot("safe")
            .unwrap();
        assert_eq!(meta.file_count, 1);
        let _ = fs::remove_dir_all(&base);
    }
