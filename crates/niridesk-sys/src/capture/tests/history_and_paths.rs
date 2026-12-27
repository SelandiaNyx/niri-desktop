//! Color swatch history ring buffer, atomic collision-free capture paths,
//! and `niridesk-capture` JSON/path validation tests.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::super::screenshot::{
    is_valid_abs_no_parent_env_path, parse_niridesk_capture_ocr_output,
    parse_niridesk_capture_region_output,
};
use super::super::*;
use super::{unique_test_dir, write_bytes_atomic};
use crate::db::StateStore;

#[test]
fn color_swatches_ring_buffer_caps_at_24_and_syncs_json() {
    let store = StateStore::open_in_memory().unwrap();
    let tmp_json = env::temp_dir().join(format!(
        "niridesk-swatches-{}-{}.json",
        std::process::id(),
        current_unix_ms()
    ));

    for idx in 0..30_u8 {
        let swatch =
            record_picked_color_swatch(&store, Some(&tmp_json), idx, 197, 187, 255).unwrap();
        assert_eq!(swatch.info.r, idx);
    }

    let stored = list_picked_color_swatches(&store).unwrap();
    assert_eq!(stored.len(), 24, "ring buffer must cap at exactly 24 swatches");
    // Newest color (`r = 29` -> `#1DC5BB`) is first; oldest `0..6` were pruned.
    assert_eq!(stored[0].info.hex, "#1DC5BB");
    assert_eq!(stored[23].info.hex, "#06C5BB");

    let json_loaded = load_swatches_json(&tmp_json);
    assert_eq!(json_loaded.len(), 24);
    assert_eq!(json_loaded[0].info.hex, "#1DC5BB");

    let _ = fs::remove_file(&tmp_json);
}

#[test]
fn unique_capture_path_avoids_collisions_and_atomic_write_leaves_zero_tmp_residue() {
    let dir = env::temp_dir().join(format!(
        "niridesk-cap-unique-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let p1 = unique_capture_path(&dir, "Screenshot", "png");
    write_bytes_atomic(&p1, b"png-1").unwrap();
    let p2 = unique_capture_path(&dir, "Screenshot", "png");
    write_bytes_atomic(&p2, b"png-2").unwrap();
    assert_ne!(p1, p2);
    assert_eq!(fs::read(&p1).unwrap(), b"png-1");
    assert_eq!(fs::read(&p2).unwrap(), b"png-2");

    let leftover_tmps = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .count();
    assert_eq!(leftover_tmps, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn niridesk_capture_cli_args_and_json_contract_handle_region_edit_ocr_and_cancel() {
    let planned = Path::new("/tmp/Shots/Screenshot_1.png");
    assert_eq!(
        build_niridesk_capture_region_args(planned, false),
        vec!["region", "--save", "/tmp/Shots/Screenshot_1.png", "--copy", "--json"]
    );
    assert_eq!(
        build_niridesk_capture_region_args(planned, true),
        vec![
            "region",
            "--save",
            "/tmp/Shots/Screenshot_1.png",
            "--copy",
            "--annotate",
            "--json"
        ]
    );
    assert_eq!(
        build_niridesk_capture_edit_args(Path::new("/tmp/in.png"), None),
        vec!["edit", "/tmp/in.png", "--copy"]
    );
    assert_eq!(
        build_niridesk_capture_edit_args(
            Path::new("/tmp/in.png"),
            Some(Path::new("/tmp/out.png"))
        ),
        vec!["edit", "/tmp/in.png", "--output", "/tmp/out.png", "--copy"]
    );
    assert_eq!(
        build_niridesk_capture_ocr_args(Some("chi_sim+eng")),
        vec!["region", "--ocr", "--lang", "chi_sim+eng", "--json"]
    );
    assert_eq!(
        build_niridesk_capture_ocr_args(None),
        vec!["region", "--ocr", "--json"]
    );

    let region_json = br#"{
        "mode": "region",
        "geometry": { "x": 120, "y": 240, "width": 800, "height": 450 },
        "physical_size": { "width": 1000, "height": 563 },
        "saved_path": "/tmp/Shots/Screenshot_1.png",
        "copied_image": true,
        "ocr_text": null,
        "ocr_language": null,
        "copied_ocr_text": false,
        "annotations_count": 2,
        "cancelled": false
    }"#;
    let outcome = parse_niridesk_capture_region_output(region_json, b"", true, planned, true)
        .expect("parse region capture outcome");
    assert_eq!(outcome.geometry, "120,240 800x450");
    assert_eq!(outcome.saved_path, PathBuf::from("/tmp/Shots/Screenshot_1.png"));
    assert!(outcome.opened_in_satty);
    assert!(outcome.copied_to_clipboard);

    // Cancelled JSON with non-zero exit code MUST map to `CaptureError::Cancelled`!
    let cancelled_json = br#"{"mode":"region","cancelled":true}"#;
    assert!(matches!(
        parse_niridesk_capture_region_output(cancelled_json, b"", false, planned, false),
        Err(CaptureError::Cancelled)
    ));
    assert!(matches!(
        parse_niridesk_capture_ocr_output(cancelled_json, b"", false, Some("chi_sim+eng")),
        Err(CaptureError::Cancelled)
    ));

    // OCR JSON with leading noise line parses cleanly
    let ocr_json = br#"warning: benign log
{
        "mode": "region",
        "geometry": { "x": 0, "y": 0, "width": 400, "height": 100 },
        "saved_path": null,
        "copied_image": false,
        "ocr_text": "  NiriDesk 2026  ",
        "ocr_language": "chi_sim+eng",
        "copied_ocr_text": true,
        "annotations_count": 0,
        "cancelled": false
    }"#;
    let ocr = parse_niridesk_capture_ocr_output(ocr_json, b"", true, Some("chi_sim+eng"))
        .expect("parse OCR JSON");
    assert_eq!(ocr.text, "NiriDesk 2026");
    assert_eq!(ocr.language_used, "chi_sim+eng");
    assert!(ocr.copied_to_clipboard);

    // Hard error with non-JSON stdout and stderr returns `CommandFailed`
    assert!(matches!(
        parse_niridesk_capture_region_output(b"", b"Wayland display closed", false, planned, false),
        Err(CaptureError::CommandFailed(msg)) if msg.contains("Wayland display closed")
    ));
}

#[test]
fn load_swatches_json_rejects_symlink_and_oversize_files() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-swatches-guard-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("create temp dir");

    let real = tmp.join("swatches.json");
    let sample = vec![PickedColorSwatch::from_rgba(12, 34, 56, 255, 1_700_000_000)];
    let payload = serde_json::to_vec(&sample).expect("serialize swatch");
    std::fs::write(&real, &payload).expect("write real swatches");
    assert_eq!(load_swatches_json(&real).len(), 1);

    let sym = tmp.join("sym.json");
    std::os::unix::fs::symlink(&real, &sym).expect("create symlink");
    assert!(load_swatches_json(&sym).is_empty());

    let big = tmp.join("big.json");
    std::fs::write(&big, vec![b' '; 260 * 1024]).expect("write oversize swatches");
    assert!(load_swatches_json(&big).is_empty());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn color_swatch_alpha_upsert_dedup_and_json_edge_cases() {
    let opaque = PickedColorSwatch::from_rgba(0x39, 0xC5, 0xBB, 255, 5678);
    assert_eq!(opaque.info.hex, "#39C5BB");
    assert_eq!(opaque.rgb_css, "rgb(57, 197, 187)");
    assert_eq!(opaque.picked_at_ms, 5678);

    let translucent = PickedColorSwatch::from_rgba(0x39, 0xC5, 0xBB, 128, 1234);
    assert_eq!(translucent.info.hex, "#39C5BB80");
    assert_eq!(translucent.rgb_css, "rgba(57, 197, 187, 0.50)");
    assert_eq!(translucent.picked_at_ms, 1234);

    let tmp = unique_test_dir("swatch-edge");
    fs::create_dir_all(&tmp).expect("create swatch temp dir");
    let mirror = tmp.join("swatches.json");
    let store = StateStore::open_in_memory().expect("open in-memory store");

    for r in 0..24_u8 {
        record_picked_color_swatch(&store, None, r, 197, 187, 255).expect("record swatch");
    }
    let before = list_picked_color_swatches(&store).expect("list 24 swatches");
    assert_eq!(before.len(), 24);
    assert_eq!(before[0].info.hex, "#17C5BB");
    assert_eq!(before[23].info.hex, "#00C5BB");

    // Re-recording the oldest swatch promotes it to index 0 without duplicating or growing past 24.
    record_picked_color_swatch(&store, Some(&mirror), 0, 197, 187, 255).expect("upsert swatch");
    let after = list_picked_color_swatches(&store).expect("list after upsert");
    assert_eq!(after.len(), 24);
    assert_eq!(after[0].info.hex, "#00C5BB");
    assert_eq!(after[23].info.hex, "#01C5BB");
    let mode = fs::metadata(&mirror).expect("stat mirror").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Missing, malformed, and >24-entry JSON files all degrade/truncate deterministically.
    assert!(load_swatches_json(&tmp.join("missing.json")).is_empty());
    let bad_json = tmp.join("bad.json");
    fs::write(&bad_json, b"{not-json").expect("write bad json");
    assert!(load_swatches_json(&bad_json).is_empty());

    let thirty: Vec<PickedColorSwatch> = (0..30_u8)
        .map(|i| PickedColorSwatch::from_rgba(i, 1, 2, 255, i64::from(i)))
        .collect();
    let thirty_path = tmp.join("thirty.json");
    fs::write(&thirty_path, serde_json::to_vec(&thirty).expect("serialize 30")).expect("write 30");
    let truncated = load_swatches_json(&thirty_path);
    assert_eq!(truncated.len(), 24);
    assert_eq!(truncated[0].info.r, 0);
    assert_eq!(truncated[23].info.r, 23);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn capture_json_and_path_validation_edge_cases() {
    let neg_geo = NiriDeskCaptureGeometry {
        x: -1920,
        y: 1080,
        width: 640,
        height: 480,
    };
    assert_eq!(neg_geo.to_slurp_string(), "-1920,1080 640x480");
    assert!(parse_niridesk_capture_json(b"").is_err());

    let empty_obj = parse_niridesk_capture_json(b"{}").expect("parse empty object");
    assert_eq!(empty_obj.mode, "");
    assert!(!empty_obj.cancelled);
    assert!(empty_obj.geometry.is_none());
    assert_eq!(empty_obj.annotations_count, 0);

    let planned = Path::new("/tmp/planned.png");
    let reg = parse_niridesk_capture_region_output(b"{}", b"", true, planned, false)
        .expect("parse minimal region json");
    assert_eq!(reg.saved_path, planned);
    assert_eq!(reg.geometry, "");
    assert!(!reg.opened_in_satty);

    let annotated = parse_niridesk_capture_region_output(
        br#"{"annotations_count":1}"#,
        b"",
        true,
        planned,
        false,
    )
    .expect("parse annotated region json");
    assert!(annotated.opened_in_satty);

    assert!(matches!(
        parse_niridesk_capture_region_output(b"{}", b"", false, planned, false),
        Err(CaptureError::CommandFailed(msg)) if msg.contains("exited non-zero")
    ));
    assert!(matches!(
        parse_niridesk_capture_region_output(b"oops", b"", false, planned, false),
        Err(CaptureError::CommandFailed(msg)) if msg.contains("region failed")
    ));
    assert!(matches!(
        parse_niridesk_capture_region_output(b"oops", b"", true, planned, false),
        Err(CaptureError::Json(_))
    ));

    let ocr_pref = parse_niridesk_capture_ocr_output(
        br#"{"ocr_text":"hi","ocr_language":"  "}"#,
        b"",
        true,
        Some("chi_sim+eng"),
    )
    .expect("parse ocr blank language fallback");
    assert_eq!(ocr_pref.language_used, "chi_sim+eng");
    let ocr_eng = parse_niridesk_capture_ocr_output(
        br#"{"ocr_text":"hi","ocr_language":"  "}"#,
        b"",
        true,
        None,
    )
    .expect("parse ocr eng fallback");
    assert_eq!(ocr_eng.language_used, "eng");
    assert!(matches!(
        parse_niridesk_capture_ocr_output(b"{}", b"boom", false, None),
        Err(CaptureError::CommandFailed(msg)) if msg.contains("boom")
    ));
    assert!(matches!(
        parse_niridesk_capture_ocr_output(b"oops", b"", false, None),
        Err(CaptureError::CommandFailed(msg)) if msg.contains("region --ocr failed")
    ));
    assert!(matches!(
        parse_niridesk_capture_ocr_output(b"oops", b"", true, None),
        Err(CaptureError::Json(_))
    ));

    for bad_bin in ["", ".", "..", "a/b", "bin\0"] {
        assert!(!command_in_path(bad_bin), "expected reject for {bad_bin:?}");
    }
    assert!(is_valid_abs_no_parent_env_path(OsStr::new("/usr/share/tessdata")));
    for bad_path in ["", "rel/path", "/usr/../etc", "/tmp/a\0b", "/tmp/a\nb"] {
        assert!(
            !is_valid_abs_no_parent_env_path(OsStr::new(bad_path)),
            "expected reject for env path {bad_path:?}"
        );
    }
}
