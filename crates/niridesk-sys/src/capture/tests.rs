//! Unit tests for `niridesk_sys::capture`.
//!
//! Covers recorder CLI args, Tesseract fallback resolution, 24-color swatch ring + JSON mirror,
//! collision-free atomic capture writes, `niridesk-capture` JSON contracts, and recorder config
//! symlink/oversize rejection, and OCR language-spec/input-size safety guards.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::ocr_and_color::{
    MAX_OCR_PNG_INPUT_BYTES, MAX_TESSERACT_LANG_SPEC_LEN, is_safe_tesseract_lang_spec,
};
use super::screenshot::{parse_niridesk_capture_ocr_output, parse_niridesk_capture_region_output};
use super::*;
use crate::db::StateStore;

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CaptureError> {
    // Use `O_CREAT|O_EXCL|O_NOFOLLOW` with `0o600` before writing so screenshots/swatches are
    // never briefly world-readable under the process umask.
    crate::fs_safe::atomic_write_bytes_strict(path, bytes, 0o600, true)?;
    Ok(())
}

#[test]
fn builds_native_recorder_args_and_resolves_tesseract_language_fallback() {
    let cfg = ScreenRecorderConfig {
        target: RecordTarget::Screen,
        fps: RecordFps::Fps160,
        codec: RecordCodec::Av1,
        include_desktop_audio: true,
        include_microphone: false,
        output_dir: PathBuf::from("/tmp/rec"),
    };
    let args = build_native_recorder_args(&cfg, Path::new("/tmp/rec/out.mp4"));
    assert_eq!(
        args,
        vec![
            "record",
            "--target",
            "screen",
            "--fps",
            "160",
            "--codec",
            "av1",
            "--audio",
            "desktop",
            "--output",
            "/tmp/rec/out.mp4",
            "--cursor",
        ]
    );

    let langs = parse_tesseract_list_langs(
        "List of available languages in \"/usr/share/tessdata/\" (3):\nchi_sim\neng\nosd\n",
    );
    assert_eq!(langs, vec!["chi_sim", "eng", "osd"]);
    assert_eq!(
        resolve_ocr_language_spec(Some("chi_sim+eng"), &langs),
        "chi_sim+eng"
    );

    // When `chi_sim` is NOT installed, must fall back cleanly to `eng`!
    let eng_only = vec!["eng".to_string(), "osd".to_string()];
    assert_eq!(
        resolve_ocr_language_spec(Some("chi_sim+eng"), &eng_only),
        "eng"
    );
}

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
fn screen_recorder_config_rejects_symlink_and_oversize_files() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-rec-cfg-strict-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp).expect("create temp dir");

    let real = tmp.join("real.json");
    let cfg = ScreenRecorderConfig {
        fps: RecordFps::Fps120,
        ..ScreenRecorderConfig::default()
    };
    cfg.save_to(&real).expect("save valid recorder config");
    assert_eq!(ScreenRecorderConfig::load_from(&real).fps, RecordFps::Fps120);

    let sym = tmp.join("sym.json");
    std::os::unix::fs::symlink(&real, &sym).expect("create symlink");
    assert_eq!(
        ScreenRecorderConfig::load_from(&sym),
        ScreenRecorderConfig::default()
    );

    let big = tmp.join("big.json");
    let big_bytes = vec![b' '; 70 * 1024];
    std::fs::write(&big, big_bytes).expect("write oversize file");
    assert_eq!(
        ScreenRecorderConfig::load_from(&big),
        ScreenRecorderConfig::default()
    );
    let _ = std::fs::remove_dir_all(&tmp);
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
fn is_safe_tesseract_lang_spec_accepts_valid_and_rejects_unsafe_specs() {
    let exact_max = "a".repeat(MAX_TESSERACT_LANG_SPEC_LEN);
    for valid in [
        "eng",
        "chi_sim+eng",
        "jpn+kor+eng",
        "chi_tra",
        "deu-frak",
        exact_max.as_str(),
    ] {
        assert!(
            is_safe_tesseract_lang_spec(valid),
            "expected valid lang spec to pass: {valid:?}"
        );
    }

    let over_max = "a".repeat(MAX_TESSERACT_LANG_SPEC_LEN + 1);
    for invalid in [
        "",
        "+",
        "eng+",
        "+eng",
        "eng++chi_sim",
        "eng+-l",
        "eng+-chi_sim",
        "-l",
        "-eng",
        "eng;rm",
        "../eng",
        "eng chi_sim",
        " eng",
        "eng ",
        "eng\0",
        "eng\u{202E}",
        "eng\u{200B}",
        "eng\u{FEFF}",
        over_max.as_str(),
    ] {
        assert!(
            !is_safe_tesseract_lang_spec(invalid),
            "expected unsafe lang spec to be rejected: {invalid:?}"
        );
    }
}

#[test]
fn resolve_ocr_language_spec_filters_unsafe_and_empty_segments() {
    let installed = vec!["chi_sim".to_string(), "eng".to_string(), "osd".to_string()];

    // Injection, traversal, control, Bidi, whitespace, and oversized specs fall back cleanly.
    let too_long = "a".repeat(MAX_TESSERACT_LANG_SPEC_LEN + 1);
    for unsafe_spec in [
        "",
        "-l",
        "eng;rm",
        "../eng",
        "eng\0",
        "eng\u{202E}",
        "eng chi_sim",
        too_long.as_str(),
    ] {
        assert_eq!(
            resolve_ocr_language_spec(Some(unsafe_spec), &installed),
            "chi_sim+eng",
            "expected fallback for unsafe spec {unsafe_spec:?}"
        );
        assert_eq!(
            resolve_ocr_language_spec(Some(unsafe_spec), &[]),
            "eng",
            "expected eng fallback with empty installed list for {unsafe_spec:?}"
        );
    }

    // Empty segments around `+` are dropped during resolution.
    assert_eq!(resolve_ocr_language_spec(Some("eng+"), &installed), "eng");
    assert_eq!(resolve_ocr_language_spec(Some("+eng"), &installed), "eng");
    assert_eq!(
        resolve_ocr_language_spec(Some("eng++chi_sim"), &installed),
        "eng+chi_sim"
    );

    // Malicious entries in `installed` are skipped during fallback selection.
    let dirty_installed = vec![
        "-l".to_string(),
        "eng;rm".to_string(),
        "osd".to_string(),
        "fra".to_string(),
    ];
    assert_eq!(resolve_ocr_language_spec(None, &dirty_installed), "fra");

    let no_safe_installed = vec!["-l".to_string(), "eng;rm".to_string(), "osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &no_safe_installed), "eng");

    // Multi-part joined spec exceeding `MAX_TESSERACT_LANG_SPEC_LEN` falls back cleanly.
    let part_a = "a".repeat(35);
    let part_b = "b".repeat(35);
    let joined_pref = format!("{part_a}+{part_b}");
    let long_installed = vec![part_a, part_b, "eng".to_string()];
    assert_eq!(
        resolve_ocr_language_spec(Some(&joined_pref), &long_installed),
        "eng"
    );
}

#[tokio::test]
async fn run_png_bytes_ocr_rejects_oversized_input_before_spawn() {
    let oversized_len = MAX_OCR_PNG_INPUT_BYTES + 1;
    let oversized = vec![0_u8; oversized_len];
    let err = run_png_bytes_ocr(&oversized, Some("eng"))
        .await
        .expect_err("oversized PNG input must fail before spawning tesseract");
    drop(oversized);

    let limit_text = MAX_OCR_PNG_INPUT_BYTES.to_string();
    let got_text = oversized_len.to_string();
    assert!(
        matches!(
            &err,
            CaptureError::CommandFailed(msg)
                if msg.contains("exceeds") && msg.contains(&limit_text) && msg.contains(&got_text)
        ),
        "unexpected error for oversized PNG input: {err:?}"
    );
}

#[tokio::test]
async fn run_png_bytes_ocr_rejects_empty_input_before_spawn() {
    let err = run_png_bytes_ocr(&[], Some("eng"))
        .await
        .expect_err("empty PNG input must fail before spawning tesseract");
    assert!(
        matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("empty")),
        "unexpected error for empty PNG input: {err:?}"
    );
}

#[tokio::test]
async fn run_png_bytes_ocr_rejects_unsafe_preferred_lang_before_spawn() {
    let dummy_png = b"\x89PNG\r\n\x1a\n";
    let over_max = "a".repeat(MAX_TESSERACT_LANG_SPEC_LEN + 1);
    for bad_lang in [
        "eng+",
        "+eng",
        "eng++chi_sim",
        "eng+-l",
        "-l",
        "eng;rm",
        "../eng",
        "eng\0",
        "eng\u{202E}",
        over_max.as_str(),
    ] {
        let err = run_png_bytes_ocr(dummy_png, Some(bad_lang))
            .await
            .expect_err("unsafe preferred_lang must fail before spawning tesseract");
        assert!(
            matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("unsafe")),
            "unexpected error for unsafe preferred_lang {bad_lang:?}: {err:?}"
        );
    }
}

#[tokio::test]
async fn run_screen_ocr_rejects_unsafe_preferred_lang_before_spawn() {
    for bad_lang in ["-l", "eng;rm", "../eng", "eng\0", "eng\u{202E}"] {
        let err = run_screen_ocr(Some(bad_lang), false)
            .await
            .expect_err("unsafe preferred_lang must fail before spawning niridesk-capture");
        assert!(
            matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("unsafe")),
            "unexpected error for unsafe screen OCR preferred_lang {bad_lang:?}: {err:?}"
        );
    }
}

#[test]
fn screen_recorder_start_rejects_unsafe_output_target_before_spawn() {
    let mut ctrl = ScreenRecorderController::new();
    for bad_output in ["", "--flag", "a/b", "DP-1\u{202E}", "DP-1\x07"] {
        let cfg = ScreenRecorderConfig {
            target: RecordTarget::Output(bad_output.to_string()),
            ..ScreenRecorderConfig::default()
        };
        let err = ctrl
            .start(&cfg)
            .expect_err("unsafe output target must fail before spawning");
        assert!(
            matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("unsafe")),
            "unexpected error for unsafe output target {bad_output:?}: {err:?}"
        );
    }
}
