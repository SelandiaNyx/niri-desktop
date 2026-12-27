//! Unit tests for `niri_snap` priority snapping, scrolling-strip reconstruction, and direct
//! `$NIRI_SOCKET` IPC envelope parsing and bounds enforcement.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::ipc_query::{
    ChildReapGuard, MAX_NIRI_JSON_BYTES, is_safe_abs_env_path, is_safe_niri_subcmd,
    is_safe_niri_variant, is_safe_wayland_display, query_niri_socket_variant,
    resolve_bin_in_path_env, run_niri_cli_bounded, sanitize_ipc_text, unwrap_niri_variant_json,
};
use super::{RectF, SnapSolver, SnapTargetKind};

const SAMPLE_OUTPUTS_JSON: &str = r#"{
    "HDMI-A-1": {
        "name": "HDMI-A-1",
        "logical": { "x": 0, "y": 0, "width": 3072, "height": 1728, "scale": 1.25, "transform": "Normal" }
    }
}"#;

const SAMPLE_WORKSPACES_JSON: &str = r#"[
    { "id": 1, "idx": 1, "output": "HDMI-A-1", "is_active": true, "is_focused": true },
    { "id": 2, "idx": 2, "output": "HDMI-A-1", "is_active": false, "is_focused": false }
]"#;

const SAMPLE_WINDOWS_JSON: &str = r#"[
    {
        "id": 19,
        "title": "NiriDesk Editor",
        "app_id": "antigravity",
        "workspace_id": 1,
        "is_focused": true,
        "is_floating": false,
        "layout": {
            "pos_in_scrolling_layout": [1, 1],
            "tile_size": [1512.0, 1640.0],
            "window_size": [1512, 1640],
            "tile_pos_in_workspace_view": [16.0, 44.0],
            "window_offset_in_tile": [0.0, 0.0]
        }
    },
    {
        "id": 65,
        "title": "Browser",
        "app_id": "google-chrome",
        "workspace_id": 1,
        "is_focused": false,
        "is_floating": false,
        "layout": {
            "pos_in_scrolling_layout": [2, 1],
            "tile_size": [1512.0, 1640.0],
            "window_size": [1512, 1640],
            "tile_pos_in_workspace_view": [1544.0, 44.0],
            "window_offset_in_tile": [0.0, 0.0]
        }
    },
    {
        "id": 99,
        "title": "Floating PIP",
        "app_id": "mpv",
        "workspace_id": 1,
        "is_focused": false,
        "is_floating": true,
        "layout": {
            "pos_in_scrolling_layout": null,
            "tile_size": [400.0, 225.0],
            "window_size": [400, 225],
            "tile_pos_in_workspace_view": [200.0, 200.0],
            "window_offset_in_tile": [0.0, 0.0]
        }
    },
    {
        "id": 77,
        "title": "Hidden Workspace Window",
        "app_id": "alacritty",
        "workspace_id": 2,
        "is_focused": false,
        "is_floating": false,
        "layout": {
            "pos_in_scrolling_layout": [1, 1],
            "tile_size": [1200.0, 900.0],
            "window_size": [1200, 900],
            "tile_pos_in_workspace_view": [50.0, 50.0],
            "window_offset_in_tile": [0.0, 0.0]
        }
    }
]"#;

#[test]
fn hover_prioritizes_floating_over_tiled_over_output_and_ignores_inactive_workspaces() {
    let solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(SAMPLE_WINDOWS_JSON),
        &[],
    );

    // Inactive workspace window #77 must not be included.
    assert!(!solver.targets.iter().any(|t| t.id == "window:77"));

    // Inside floating PIP overlapping tiled window #19 -> selects floating PIP.
    let hover_pip = solver.hover_target(250.0, 250.0).unwrap();
    assert_eq!(hover_pip.id, "window:99");
    assert_eq!(hover_pip.kind, SnapTargetKind::FloatingWindow);

    // Inside tiled window #19 outside PIP -> selects tiled #19.
    let hover_ed = solver.hover_target(800.0, 800.0).unwrap();
    assert_eq!(hover_ed.id, "window:19");
    assert_eq!(hover_ed.kind, SnapTargetKind::TiledWindow);

    // In output gap margin outside windows -> falls back to output HDMI-A-1.
    let hover_gap = solver.hover_target(4.0, 4.0).unwrap();
    assert_eq!(hover_gap.id, "output:HDMI-A-1");
    assert_eq!(hover_gap.kind, SnapTargetKind::Output);

    // Focused window resolves to #19.
    assert_eq!(solver.focused_window().unwrap().id, "window:19");
}

#[test]
fn magnetic_drag_snaps_within_threshold_and_emits_alignment_guides() {
    let solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(SAMPLE_WINDOWS_JSON),
        &[],
    );

    // Drag starting near (16, 44) and ending near (1528, 1684) snaps cleanly to window:19!
    let snapped = solver.snap_drag_rect(22.0, 49.0, 1522.0, 1679.0, 12.0, true);
    assert_eq!(snapped.rect, RectF::new(16.0, 44.0, 1512.0, 1640.0));
    assert_eq!(snapped.matched_target_id.as_deref(), Some("window:19"));
    assert!(!snapped.guides.vertical_x.is_empty());
    assert!(!snapped.guides.horizontal_y.is_empty());

    // Disabling snap (Alt held) returns exact raw drag rect with zero guides.
    let raw = solver.snap_drag_rect(22.0, 49.0, 1522.0, 1679.0, 12.0, false);
    assert_eq!(raw.rect, RectF::new(22.0, 49.0, 1500.0, 1630.0));
    assert!(raw.guides.vertical_x.is_empty());
    assert!(raw.matched_target_id.is_none());
}

#[test]
fn reconstructs_scrolling_strip_when_tile_pos_in_workspace_view_is_null() {
    let null_pos_windows = r#"[
        {
            "id": 19,
            "title": "Left Tile",
            "app_id": "antigravity",
            "workspace_id": 1,
            "is_focused": true,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [1, 1],
                "tile_size": [1512.0, 1640.8],
                "window_size": [1512, 1641],
                "tile_pos_in_workspace_view": null,
                "window_offset_in_tile": [0.0, 0.0]
            }
        },
        {
            "id": 65,
            "title": "Right Tile",
            "app_id": "google-chrome",
            "workspace_id": 1,
            "is_focused": false,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [2, 1],
                "tile_size": [1512.0, 1640.8],
                "window_size": [1512, 1641],
                "tile_pos_in_workspace_view": null,
                "window_offset_in_tile": [0.0, 0.0]
            }
        }
    ]"#;
    let solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(null_pos_windows),
        &[],
    );
    let w19 = solver.targets.iter().find(|t| t.id == "window:19").unwrap();
    let w65 = solver.targets.iter().find(|t| t.id == "window:65").unwrap();
    assert!(w19.rect.x < w65.rect.x);
    assert!((w19.rect.width - 1512.0).abs() < 1.0);
    assert!((w65.rect.width - 1512.0).abs() < 1.0);

    // Fullscreen / full-width focused column (3072x1728) aligns cleanly to exact (0, 0, 3072, 1728).
    let fullscreen_focused = r#"[
        {"id":19,"title":"Left","app_id":"a","workspace_id":1,"is_focused":false,"is_floating":false,
         "layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1512.0,1640.8],"window_size":[1512,1641],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}},
        {"id":65,"title":"Fullscreen","app_id":"b","workspace_id":1,"is_focused":true,"is_floating":false,
         "layout":{"pos_in_scrolling_layout":[2,1],"tile_size":[3072.0,1728.0],"window_size":[3072,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}}
    ]"#;
    let fs_solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(fullscreen_focused),
        &[],
    );
    let focused = fs_solver.focused_window().unwrap();
    assert_eq!(focused.id, "window:65");
    assert_eq!(focused.rect, RectF::new(0.0, 0.0, 3072.0, 1728.0));
}

#[test]
fn direct_niri_socket_ipc_queries_variants_and_rejects_errors_and_oversized_payloads() {
    assert!(unwrap_niri_variant_json(r#"{"Err":"nope"}"#, "Outputs").is_none());
    assert!(unwrap_niri_variant_json("not-json", "Outputs").is_none());
    assert!(unwrap_niri_variant_json(r#"{"Ok":{"Workspaces":[]}}"#, "Outputs").is_none());

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sock_dir = std::env::temp_dir().join(format!(
        "niridesk-snap-ipc-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join("niri.sock");

    let listener = UnixListener::bind(&sock_path).unwrap();
    let server = thread::spawn(move || {
        // Serve 6 sequential queries: Outputs, Workspaces, Windows, Err, malformed, oversized.
        for req_idx in 0..6 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut req_line);
            let resp = match req_idx {
                0 => format!(
                    "{{\"Ok\":{{\"Outputs\":{}}}}}\n",
                    SAMPLE_OUTPUTS_JSON.replace('\n', "")
                ),
                1 => format!(
                    "{{\"Ok\":{{\"Workspaces\":{}}}}}\n",
                    SAMPLE_WORKSPACES_JSON.replace('\n', "")
                ),
                2 => format!(
                    "{{\"Ok\":{{\"Windows\":{}}}}}\n",
                    SAMPLE_WINDOWS_JSON.replace('\n', "")
                ),
                3 => "{\"Err\":\"compositor error\"}\n".to_string(),
                4 => "{broken json\n".to_string(),
                _ => {
                    let mut huge = String::with_capacity(MAX_NIRI_JSON_BYTES + 64);
                    huge.push_str("{\"Ok\":{\"Outputs\":\"");
                    huge.extend(std::iter::repeat_n('x', MAX_NIRI_JSON_BYTES + 16));
                    huge.push_str("\"}}\n");
                    huge
                }
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let outs = query_niri_socket_variant(&sock_path, "Outputs");
    let wss = query_niri_socket_variant(&sock_path, "Workspaces");
    let wins = query_niri_socket_variant(&sock_path, "Windows");
    assert!(outs.is_some() && wss.is_some() && wins.is_some());

    let solver = SnapSolver::from_niri_json(outs.as_deref(), wss.as_deref(), wins.as_deref(), &[]);
    assert_eq!(solver.focused_window().unwrap().id, "window:19");
    assert!(!solver.targets.iter().any(|t| t.id == "window:77"));

    assert!(query_niri_socket_variant(&sock_path, "Outputs").is_none()); // Err
    assert!(query_niri_socket_variant(&sock_path, "Outputs").is_none()); // malformed
    assert!(query_niri_socket_variant(&sock_path, "Outputs").is_none()); // oversized

    let _ = server.join();
    let _ = fs::remove_dir_all(&sock_dir);
}

#[test]
fn niri_variant_and_subcmd_validators_reject_injection_and_flags() {
    for good in ["Outputs", "Workspaces", "Windows"] {
        assert!(is_safe_niri_variant(good));
    }
    let long = "a".repeat(65);
    for bad in [
        "",
        "-j",
        "--help",
        "Outputs\"\n\"Action",
        "Outputs\u{202E}",
        "../sock",
        long.as_str(),
    ] {
        assert!(!is_safe_niri_variant(bad), "expected variant rejection for {bad:?}");
    }

    for good in ["outputs", "workspaces", "windows", "overview-state"] {
        assert!(is_safe_niri_subcmd(good));
    }
    for bad in [
        "",
        "-j",
        "--json",
        "Outputs",
        "outputs;id",
        "outputs\u{202E}",
        "outputs\n",
        long.as_str(),
    ] {
        assert!(!is_safe_niri_subcmd(bad), "expected subcmd rejection for {bad:?}");
    }
}

#[test]
fn query_niri_socket_variant_rejects_unsafe_variant_before_connecting() {
    let missing = Path::new("/nonexistent/niridesk-snap.sock");
    assert!(query_niri_socket_variant(missing, "Outputs\"\n\"Err").is_none());
    assert!(query_niri_socket_variant(missing, "-evil").is_none());
    assert!(query_niri_socket_variant(missing, "Outputs\u{202E}").is_none());
    assert!(query_niri_socket_variant(Path::new(""), "Outputs").is_none());
}

#[test]
fn sanitize_ipc_text_strips_bidi_ansi_controls_and_caps_length() {
    let dirty = "  \u{202E}err\x1b[31m\x07\r\n\t\u{2066}msg\u{2069}\u{061C}\u{200E}\x00  ";
    assert_eq!(sanitize_ipc_text(dirty, 64), "err msg");
    assert_eq!(sanitize_ipc_text(dirty, 0), "");
    assert_eq!(sanitize_ipc_text("a   b", 2), "a");
    assert_eq!(sanitize_ipc_text("a   b", 3), "a b");
    assert_eq!(sanitize_ipc_text("\u{202E}\u{2066}\x07\n ", 32), "");
}

#[test]
fn run_niri_cli_bounded_rejects_leading_dash_program_and_subcmd() {
    let prog_err = run_niri_cli_bounded("-niri", "outputs", Duration::from_millis(50), 1024)
        .expect_err("leading-dash program must fail");
    assert!(prog_err.contains("rejected unsafe command name"));

    let flag_err = run_niri_cli_bounded("/bin/sh", "--help", Duration::from_millis(50), 1024)
        .expect_err("flag subcmd must fail");
    assert!(flag_err.contains("rejected unsafe subcommand"));

    let bidi_err = run_niri_cli_bounded("/bin/sh", "bad\u{202E}cmd", Duration::from_millis(50), 1024)
        .expect_err("bidi subcmd must fail");
    assert!(bidi_err.contains("rejected unsafe subcommand"));
    assert!(!bidi_err.contains('\u{202E}'));
}

#[test]
fn run_niri_cli_bounded_kills_hanging_child_and_enforces_stdout_cap() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("niridesk-snap-cli-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-niri.sh");
    let body = r#"#!/bin/sh
case "$3" in
    outputs) sleep 10 ;;
    workspaces) printf '0123456789abcdef0123456789abcdef' ;;
    windows) printf '{}' ;;
    *) exit 7 ;;
esac
"#;
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let prog = script.to_str().unwrap();

    let started = Instant::now();
    let timeout_err = run_niri_cli_bounded(prog, "outputs", Duration::from_millis(120), 1024)
        .expect_err("hanging fake niri must time out");
    assert!(timeout_err.contains("timed out"));
    assert!(started.elapsed() < Duration::from_secs(2));

    let cap_err = run_niri_cli_bounded(prog, "workspaces", Duration::from_secs(2), 16)
        .expect_err("oversized stdout must fail");
    assert!(cap_err.contains("byte safety limit"));

    let ok = run_niri_cli_bounded(prog, "windows", Duration::from_secs(2), 1024)
        .expect("valid json should succeed");
    assert_eq!(ok, "{}");

    let exit_err = run_niri_cli_bounded(prog, "layers", Duration::from_secs(2), 1024)
        .expect_err("non-zero exit must fail");
    assert!(exit_err.contains("exited with status"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn child_reap_guard_kills_and_reaps_running_child_on_drop() {
    let child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn sleep");
    let pid = child.id();
    let proc_dir = Path::new("/proc").join(pid.to_string());
    assert!(proc_dir.exists());
    {
        let _guard = ChildReapGuard::new(child);
    }
    assert!(!proc_dir.exists(), "reaped child pid {pid} must not linger");
}

#[test]
fn env_path_wayland_display_and_path_lookup_reject_dot_segments() {
    for good in ["/run/user/1000/niri.sock", "/usr/bin", "/opt/foo..bar/bin", "/a/.hidden/b"] {
        assert!(is_safe_abs_env_path(OsStr::new(good)), "expected safe abs path: {good}");
        assert!(is_safe_wayland_display(OsStr::new(good)), "expected safe wayland display: {good}");
    }
    for bad in ["", "rel/path", "/a/./b", "/./bin", "/a/.", "/a/../b", "/..", "/a/b/..", "/a\n/b"] {
        assert!(!is_safe_abs_env_path(OsStr::new(bad)), "expected rejected abs path: {bad:?}");
        assert!(!is_safe_wayland_display(OsStr::new(bad)), "expected rejected wayland display: {bad:?}");
    }
    assert!(is_safe_wayland_display(OsStr::new("wayland-1")));
    for bad_rel in [".", "..", "a/b", "wayland-1\0"] {
        assert!(!is_safe_wayland_display(OsStr::new(bad_rel)), "expected rejected rel display: {bad_rel:?}");
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("niridesk-snap-dot-{}-{nanos}", std::process::id()));
    let good_bin_dir = dir.join("bin");
    fs::create_dir_all(&good_bin_dir).unwrap();
    let bin = good_bin_dir.join("fake-tool");
    fs::write(&bin, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();

    let dot_dir = format!("{}/.", dir.display());
    let dot_sub = format!("{}/./bin", dir.display());
    let dotdot_sub = format!("{}/bin/../bin", dir.display());
    let bad_path = format!("{dot_dir}:{dot_sub}:{dotdot_sub}");
    assert_eq!(resolve_bin_in_path_env("fake-tool", OsStr::new(&bad_path)), None);
    let mixed_path = format!("{dot_sub}:{dotdot_sub}:{}", good_bin_dir.display());
    assert_eq!(resolve_bin_in_path_env("fake-tool", OsStr::new(&mixed_path)), Some(bin));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn from_niri_json_handles_empty_malformed_and_unicode_bidi_titles() {
    for (outs, wss, wins) in [
        (None, None, None),
        (Some(""), Some(""), Some("")),
        (Some("not-json"), Some("[]"), Some("{}")),
        (Some("{}"), Some("[]"), Some("[]")),
    ] {
        let solver = SnapSolver::from_niri_json(outs, wss, wins, &[]);
        assert!(solver.targets.is_empty());
        assert!(solver.focused_window().is_none());
        assert!(solver.hover_target(10.0, 10.0).is_none());
    }

    let unicode_windows = r#"[
        {
            "id": 101,
            "title": "终端\u202ETest 🚀\u0007",
            "app_id": "kitty",
            "workspace_id": 1,
            "is_focused": true,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [1, 1],
                "tile_size": [800.0, 600.0],
                "window_size": [800, 600],
                "tile_pos_in_workspace_view": [0.0, 0.0],
                "window_offset_in_tile": [0.0, 0.0]
            }
        }
    ]"#;
    let solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(unicode_windows),
        &[],
    );
    let focused = solver.focused_window().expect("unicode window must parse");
    assert_eq!(focused.id, "window:101");
    assert_eq!(focused.rect, RectF::new(0.0, 0.0, 800.0, 600.0));
}

#[test]
fn snap_drag_rect_handles_reversed_coords_zero_size_and_non_positive_threshold() {
    let solver = SnapSolver::from_niri_json(
        Some(SAMPLE_OUTPUTS_JSON),
        Some(SAMPLE_WORKSPACES_JSON),
        Some(SAMPLE_WINDOWS_JSON),
        &[],
    );

    // Reversed drag (bottom-right -> top-left) near window:19 still normalizes and snaps.
    let rev = solver.snap_drag_rect(1522.0, 1679.0, 22.0, 49.0, 12.0, true);
    assert_eq!(rev.rect, RectF::new(16.0, 44.0, 1512.0, 1640.0));
    assert_eq!(rev.matched_target_id.as_deref(), Some("window:19"));

    // Zero-size click drag does not panic.
    let click = solver.snap_drag_rect(100.0, 100.0, 100.0, 100.0, 12.0, true);
    assert!(click.rect.width >= 0.0 && click.rect.height >= 0.0);

    // Zero threshold leaves raw coordinates unsnapped.
    let zero_thresh = solver.snap_drag_rect(22.0, 49.0, 1522.0, 1679.0, 0.0, true);
    assert_eq!(zero_thresh.rect, RectF::new(22.0, 49.0, 1500.0, 1630.0));
    assert!(zero_thresh.guides.vertical_x.is_empty());
}

#[test]
fn sanitize_ipc_text_preserves_unicode_and_truncates_on_char_boundaries() {
    let unicode = "你好世界🚀\u{202E}ok\x1b[1;32m\t\r\nend";
    assert_eq!(sanitize_ipc_text(unicode, 64), "你好世界🚀ok end");
    // Truncating mid-string must always yield valid UTF-8 with exact char count cap.
    let trunc_3 = sanitize_ipc_text(unicode, 3);
    assert_eq!(trunc_3, "你好世");
    assert_eq!(trunc_3.chars().count(), 3);
    assert_eq!(sanitize_ipc_text("   \t\r\n   ", 16), "");
    assert_eq!(sanitize_ipc_text("\x1b[31m\x1b[0m", 16), "");
}

#[test]
fn env_path_and_wayland_display_reject_bidi_and_control_characters() {
    // Control chars (\r, \t, \x07, \x1b) must be rejected.
    for bad in ["/tmp/a\rb", "/tmp/a\tb", "/tmp/a\x07b", "/tmp/a\x1bb"] {
        assert!(!is_safe_abs_env_path(OsStr::new(bad)), "expected abs path rejection: {bad:?}");
        assert!(
            !is_safe_wayland_display(OsStr::new(bad)),
            "expected wayland display rejection: {bad:?}"
        );
    }
    // Canonical 17 Bidi/invisible format chars must be rejected in paths and display names.
    for ch in crate::sanitize::BIDI_ALL_17.chars() {
        let abs = format!("/tmp/dir{ch}x");
        assert!(
            !is_safe_abs_env_path(OsStr::new(&abs)),
            "expected abs path Bidi rejection for U+{:04X}",
            ch as u32
        );
        assert!(
            !is_safe_wayland_display(OsStr::new(&abs)),
            "expected abs wayland display Bidi rejection for U+{:04X}",
            ch as u32
        );
        let rel = format!("wayland-{ch}1");
        assert!(
            !is_safe_wayland_display(OsStr::new(&rel)),
            "expected rel wayland display Bidi rejection for U+{:04X}",
            ch as u32
        );
    }
    for bidi in ["/tmp/dir\u{202E}", "/tmp/\u{2066}bin\u{2069}"] {
        assert!(!is_safe_abs_env_path(OsStr::new(bidi)));
        assert!(!is_safe_wayland_display(OsStr::new(bidi)));
    }
    for bad_rel in ["wayland\t1", "wayland\r1", "wayland\x071"] {
        assert!(
            !is_safe_wayland_display(OsStr::new(bad_rel)),
            "expected rel display rejection: {bad_rel:?}"
        );
    }
    assert!(!is_safe_wayland_display(OsStr::new("wayland-\u{202E}1")));
}
