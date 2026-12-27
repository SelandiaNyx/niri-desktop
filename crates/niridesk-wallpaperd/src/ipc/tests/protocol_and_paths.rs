//! Protocol round-trip, malformed JSON, output-target normalization, and socket directory
//! privacy invariant tests for `niridesk-wallpaperd` IPC.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use crate::crossfade::DEFAULT_CROSSFADE_MS;
use crate::fit::{WallpaperFitMode, WallpaperLayer};
use crate::image_decode::MediaKind;

use super::super::paths_and_types::{
    current_uid, has_safe_dir_metadata, is_non_tmp_abs_clean, is_safe_nested_socket_dir,
    resolve_socket_path_from,
};
use super::super::{
    DEFAULT_SOCKET_FILENAME, IpcRequest, IpcResponse, LoadRequest, SetFitModeRequest,
    WallpaperEvent, default_socket_path, normalize_output_target, resolve_default_socket_path,
};
use super::{IpcTestResult, TempDir, sample_daemon_status};

#[test]
fn ndjson_protocol_round_trips_all_requests_and_video_eof_event() {
    let def = LoadRequest::new("/wallpapers/default.png");
    assert_eq!((def.crossfade_ms, def.output, def.finite_playback), (Some(DEFAULT_CROSSFADE_MS), None, None));

    let requests = [
        IpcRequest::Ping,
        IpcRequest::Status,
        IpcRequest::Subscribe,
        IpcRequest::Shutdown,
        IpcRequest::Load(LoadRequest {
            output: Some("HDMI-A-1".to_string()),
            fit_mode: Some(WallpaperFitMode::Cover),
            finite_playback: Some(true),
            crossfade_ms: Some(300),
            ..LoadRequest::new("/wallpapers/miku.mp4")
        }),
        IpcRequest::SetPaused { paused: true, output: None },
        IpcRequest::SetAudio { muted: Some(true), volume: Some(60), output: Some("HDMI-A-1".to_string()) },
        IpcRequest::SetSpeed { speed: 1.25, output: None },
        IpcRequest::SetFitMode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Contain,
            align_x: Some(0.0),
            align_y: Some(-0.2),
            zoom: Some(1.1),
            bg_color: Some("#0b0f14".to_string()),
            blur_backdrop: Some(true),
            finite_playback: Some(true),
            output: None,
        }),
        IpcRequest::SetLayer { layer: WallpaperLayer::Bottom, output: None },
    ];
    for req in &requests {
        let line = serde_json::to_string(req).expect("serialize request");
        assert!(!line.contains('\n'));
        assert_eq!(&serde_json::from_str::<IpcRequest>(&line).expect("decode request"), req);
    }

    let eof = WallpaperEvent::VideoEof { output: "HDMI-A-1".into(), path: "/wallpapers/miku.mp4".into() };
    let eof_json = serde_json::to_string(&eof).expect("serialize eof");
    assert_eq!(eof_json, r#"{"event":"video_eof","output":"HDMI-A-1","path":"/wallpapers/miku.mp4"}"#);
    assert_eq!(serde_json::from_str::<WallpaperEvent>(&eof_json).expect("decode eof"), eof);
}

#[test]
fn all_responses_and_events_round_trip_single_line() {
    let responses = [
        IpcResponse::Ok { message: "loaded".into() },
        IpcResponse::Pong { pid: 99, version: "0.1.0".into() },
        IpcResponse::Status(sample_daemon_status("/run/user/1000/niridesk-wallpaperd.sock")),
        IpcResponse::Subscribed,
        IpcResponse::Error { message: "bad input".into() },
    ];
    for resp in &responses {
        let line = serde_json::to_string(resp).expect("serialize response");
        assert!(!line.contains(['\n', '\r']));
        assert_eq!(&serde_json::from_str::<IpcResponse>(&line).expect("decode response"), resp);
    }

    let events = [
        WallpaperEvent::VideoEof { output: "DP-1".into(), path: "/a.mp4".into() },
        WallpaperEvent::MediaLoaded { output: "DP-1".into(), path: "/a.png".into(), kind: MediaKind::Image, width: 1920, height: 1080 },
        WallpaperEvent::MediaError { output: "DP-1".into(), path: "/bad.mp4".into(), error: "decode failed".into() },
        WallpaperEvent::PausedChanged { output: "DP-1".into(), paused: true },
        WallpaperEvent::OutputAdded { output: "eDP-1".into(), logical_width: 1920, logical_height: 1200, physical_width: 2880, physical_height: 1800, scale_120: 180 },
        WallpaperEvent::OutputRemoved { output: "eDP-1".into() },
        WallpaperEvent::ColorFieldUpdated {
            output: "DP-1".into(),
            path: "/a.png".into(),
            seeds_hex: vec!["#112233".into(), "#aabbcc".into()],
            edge_luma_p95_permille: [100, 200, 300, 400],
            mean_luma_permille: 250,
            scene_cut: true,
        },
        WallpaperEvent::ShuttingDown,
    ];
    let mut tags = HashSet::new();
    for event in &events {
        let line = serde_json::to_string(event).expect("serialize event");
        assert!(!line.contains('\n'));
        let val: serde_json::Value = serde_json::from_str(&line).expect("parse value");
        assert!(tags.insert(val["event"].as_str().expect("event tag").to_string()));
        assert_eq!(&serde_json::from_str::<WallpaperEvent>(&line).expect("decode event"), event);
    }
    assert_eq!(tags.len(), events.len());
}

#[test]
fn malformed_ndjson_and_non_finite_floats_behave_safely() {
    for raw in [
        "", "   \t\r  ", "\u{feff}{\"cmd\":\"ping\"}", "{", "[]", "null", "\"ping\"",
        r#"{"cmd":"unknown_command"}"#, r#"{"cmd":"load"}"#,
        r#"{"cmd":"set_paused","paused":"yes"}"#, r#"{"cmd":"set_audio","volume":999}"#,
        r#"{"cmd":"set_audio","volume":-1}"#, r#"{"cmd":"set_speed","speed":"fast"}"#,
        r#"{"cmd":"set_layer","layer":"overlay_invalid"}"#,
        r#"{"cmd":"ping"}{"cmd":"ping"}"#, r#"{"cmd":"ping"} trailing"#,
        r#"{"cmd":"load","path":"/a","crossfade_ms":-5}"#,
    ] {
        assert!(serde_json::from_str::<IpcRequest>(raw).is_err(), "expected error for {raw:?}");
    }
    let deep = format!("{}{}", "[".repeat(256), "]".repeat(256));
    assert!(serde_json::from_str::<IpcRequest>(&deep).is_err());

    // Serde JSON encodes non-finite floats as `null`, decoding back to `None`.
    let non_finite = IpcRequest::Load(LoadRequest {
        align_x: Some(f64::NAN),
        align_y: Some(f64::INFINITY),
        zoom: Some(f64::NEG_INFINITY),
        speed: Some(f64::NAN),
        ..LoadRequest::new("/wallpapers/nan.png")
    });
    let json = serde_json::to_string(&non_finite).expect("serialize non-finite");
    match serde_json::from_str::<IpcRequest>(&json).expect("decode non-finite") {
        IpcRequest::Load(r) => assert_eq!((r.align_x, r.align_y, r.zoom, r.speed), (None, None, None, None)),
        other => panic!("expected Load, got {other:?}"),
    }
}

#[test]
fn load_request_escapes_bidi_control_unicode_whitespace_and_shell_metachars() {
    let hostile = "/wp/a'b\"c;rm -rf /;$(id)`w`&\\p%\n\r\t\0\x1b\u{0085}\u{00a0}\u{2003}\u{200b}\u{202e}4pm.txt\u{2066}";
    let req = IpcRequest::Load(LoadRequest {
        path: hostile.into(),
        output: Some("DP-1\u{202e}\u{2069}\t\u{00a0}".into()),
        fallback_image: Some("/fb/'q' & \"d\"\\end.png".into()),
        ..LoadRequest::new(hostile)
    });
    let line = serde_json::to_string(&req).expect("serialize hostile load");
    assert!(!line.contains(['\n', '\r', '\0']));
    assert_eq!(serde_json::from_str::<IpcRequest>(&line).expect("decode hostile load"), req);
}

#[test]
fn normalize_output_target_and_default_socket_path_invariants() {
    for all_case in [
        None, Some(""), Some("   "), Some("\t\r\n"), Some("\u{00a0}\u{2003}\u{3000}"),
        Some("all"), Some("ALL"), Some("All"), Some(" \u{00a0}aLl\t"), Some("*"), Some(" * "),
    ] {
        assert_eq!(normalize_output_target(all_case), None, "case {all_case:?}");
    }
    assert_eq!(normalize_output_target(Some("  HDMI-A-1\t")), Some("HDMI-A-1".into()));
    assert_eq!(normalize_output_target(Some("all\u{200b}")), Some("all\u{200b}".into()));
    assert_eq!(normalize_output_target(Some("DP-1\u{202e}")), Some("DP-1\u{202e}".into()));

    let resolved = resolve_default_socket_path().expect("resolve socket path");
    let fallback = default_socket_path();
    for p in [resolved, fallback] {
        assert!(!p.starts_with("/tmp"));
        assert_eq!(p.file_name().and_then(|n| n.to_str()), Some(DEFAULT_SOCKET_FILENAME));
    }
}

#[test]
fn socket_dir_privacy_invariants_reject_unsafe_paths_and_modes() -> IpcTestResult {
    let uid = current_uid();
    let tmp = TempDir::new("dir-invariants");

    // Path shape checks: reject relative, `/tmp`, `/var/tmp`, and `..` traversal.
    for bad in [
        "relative/dir",
        ".",
        "/tmp",
        "/tmp/custom-xdg",
        "/var/tmp/custom-xdg",
        "/run/user/1000/../1001",
    ] {
        assert!(!is_non_tmp_abs_clean(Path::new(bad)), "expected reject for {bad}");
    }
    assert!(is_non_tmp_abs_clean(Path::new("/run/user/1000")));
    assert!(is_non_tmp_abs_clean(Path::new("/tmpx/private")));

    // Env resolution rejects unsafe candidates and fails closed when all candidates are invalid.
    let err = resolve_socket_path_from(
        Some(PathBuf::from("rel/rt")),
        PathBuf::from("/tmp/fake-run-user"),
        Some(PathBuf::from("/tmp/state")),
        Some(PathBuf::from("/var/tmp/home")),
        Some(PathBuf::from("/run/user/1000/../../tmp/pw")),
        uid,
    );
    assert!(matches!(err, Err(e) if e.kind() == io::ErrorKind::NotFound));

    // Directory metadata checks: strict `0700` vs non-writable base `0755`, symlinks, files.
    let d700 = tmp.path().join("d700");
    let d755 = tmp.path().join("d755");
    let d775 = tmp.path().join("d775");
    let d777 = tmp.path().join("d777");
    for (p, mode) in [(&d700, 0o700), (&d755, 0o755), (&d775, 0o775), (&d777, 0o777)] {
        fs::create_dir(p)?;
        fs::set_permissions(p, fs::Permissions::from_mode(mode))?;
    }
    let link = tmp.path().join("link-to-700");
    symlink(&d700, &link)?;
    let reg = tmp.path().join("regular");
    fs::write(&reg, b"x")?;
    fs::set_permissions(&reg, fs::Permissions::from_mode(0o700))?;

    assert!(has_safe_dir_metadata(&d700, uid, true));
    assert!(!has_safe_dir_metadata(&d755, uid, true));
    assert!(has_safe_dir_metadata(&d755, uid, false));
    assert!(!has_safe_dir_metadata(&d775, uid, false));
    assert!(!has_safe_dir_metadata(&d777, uid, false));
    assert!(!has_safe_dir_metadata(&link, uid, false));
    assert!(!has_safe_dir_metadata(&reg, uid, true));

    // Nested socket dir check: missing leaf OK, `0700` leaf OK, `0755` leaf or symlink rejected.
    let base = tmp.path().join("state-base");
    fs::create_dir(&base)?;
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755))?;
    assert!(is_safe_nested_socket_dir(&base, &["niridesk-wallpaperd"], uid, false));

    let leaf = base.join("niridesk-wallpaperd");
    fs::create_dir(&leaf)?;
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o755))?;
    assert!(!is_safe_nested_socket_dir(&base, &["niridesk-wallpaperd"], uid, false));
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o700))?;
    assert!(is_safe_nested_socket_dir(&base, &["niridesk-wallpaperd"], uid, false));

    let sym_base = tmp.path().join("sym-state");
    fs::create_dir(&sym_base)?;
    fs::set_permissions(&sym_base, fs::Permissions::from_mode(0o700))?;
    symlink(&leaf, sym_base.join("niridesk-wallpaperd"))?;
    assert!(!is_safe_nested_socket_dir(&sym_base, &["niridesk-wallpaperd"], uid, false));
    Ok(())
}
