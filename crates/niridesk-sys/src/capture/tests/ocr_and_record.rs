//! Tesseract OCR language/input-size safety guards and screen recorder
//! argument, configuration, and controller tests.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::super::ocr_and_color::{
    MAX_OCR_PNG_INPUT_BYTES, MAX_TESSERACT_LANG_SPEC_LEN, is_safe_tesseract_lang_spec,
};
use super::super::*;
use super::{ALL_17_BIDI, unique_test_dir};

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

#[test]
fn parse_tesseract_langs_dedups_and_resolve_ocr_handles_edge_cases() {
    assert!(parse_tesseract_list_langs("").is_empty());
    let parsed = parse_tesseract_list_langs(
        "List of available languages (3):\n  eng \n\nchi_sim\neng\nError: skip me\nfoo bar\n",
    );
    assert_eq!(parsed, vec!["eng", "chi_sim"]);

    let both = vec!["chi_sim".to_string(), "eng".to_string(), "osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(Some("   "), &both), "chi_sim+eng");
    assert_eq!(resolve_ocr_language_spec(Some("   "), &[]), "eng");
    assert_eq!(resolve_ocr_language_spec(None, &["chi_sim".to_string()]), "chi_sim");
    assert_eq!(resolve_ocr_language_spec(None, &["eng".to_string()]), "eng");
    assert_eq!(resolve_ocr_language_spec(None, &["osd".to_string()]), "eng");
    assert_eq!(resolve_ocr_language_spec(None, &[]), "eng");
    assert_eq!(
        resolve_ocr_language_spec(Some("fra+deu"), &["fra".to_string(), "eng".to_string()]),
        "fra"
    );
    assert_eq!(resolve_ocr_language_spec(Some("fra"), &[]), "fra");
    assert_eq!(
        resolve_ocr_language_spec(Some("chi_sim+eng"), &["jpn".to_string(), "kor".to_string()]),
        "jpn"
    );
    assert_eq!(
        resolve_ocr_language_spec(Some("  eng + chi_sim  "), &both),
        "eng+chi_sim"
    );
}

#[test]
fn recorder_enums_audio_matrix_and_config_edge_cases() {
    assert_eq!(RecordTarget::Screen.as_cli_arg(), "screen");
    assert_eq!(RecordTarget::Portal.as_cli_arg(), "portal");
    assert_eq!(RecordTarget::FocusedWindow.as_cli_arg(), "focused");
    assert_eq!(
        RecordTarget::Output("HDMI-A-1".to_string()).as_cli_arg(),
        "HDMI-A-1"
    );

    assert_eq!(
        RecordFps::ALL,
        [RecordFps::Fps60, RecordFps::Fps120, RecordFps::Fps160]
    );
    for (raw, expected) in [
        (0, RecordFps::Fps60),
        (59, RecordFps::Fps60),
        (60, RecordFps::Fps60),
        (99, RecordFps::Fps60),
        (100, RecordFps::Fps120),
        (120, RecordFps::Fps120),
        (159, RecordFps::Fps120),
        (160, RecordFps::Fps160),
        (240, RecordFps::Fps160),
    ] {
        assert_eq!(RecordFps::from_u32(raw), expected, "fps={raw}");
    }

    assert_eq!(RecordCodec::Auto.as_cli_arg(), "auto");
    assert_eq!(RecordCodec::Av1.as_cli_arg(), "av1");
    assert_eq!(RecordCodec::Hevc.as_cli_arg(), "hevc");
    assert_eq!(RecordCodec::H264.as_cli_arg(), "h264");

    for (desktop, mic, expected_audio) in [
        (true, true, "both"),
        (true, false, "desktop"),
        (false, true, "mic"),
        (false, false, "none"),
    ] {
        let cfg = ScreenRecorderConfig {
            include_desktop_audio: desktop,
            include_microphone: mic,
            ..ScreenRecorderConfig::default()
        };
        let args = build_native_recorder_args(&cfg, Path::new("/tmp/cap.mp4"));
        let idx = args.iter().position(|a| a == "--audio").expect("--audio flag");
        assert_eq!(args[idx + 1], expected_audio);
    }

    let tmp = unique_test_dir("rec-edge");
    fs::create_dir_all(&tmp).expect("create rec temp dir");
    assert_eq!(
        ScreenRecorderConfig::load_from(&tmp.join("missing.json")),
        ScreenRecorderConfig::default()
    );
    let corrupt = tmp.join("corrupt.json");
    fs::write(&corrupt, b"{broken").expect("write corrupt json");
    assert_eq!(
        ScreenRecorderConfig::load_from(&corrupt),
        ScreenRecorderConfig::default()
    );

    let cfg_path = tmp.join("cfg.json");
    ScreenRecorderConfig::default().save_to(&cfg_path).expect("save cfg");
    assert_eq!(
        fs::metadata(&cfg_path).expect("stat cfg").permissions().mode() & 0o777,
        0o600
    );
    let sym = tmp.join("sym-cfg.json");
    std::os::unix::fs::symlink(&cfg_path, &sym).expect("create cfg symlink");
    assert!(matches!(
        ScreenRecorderConfig::default().save_to(&sym),
        Err(CaptureError::Io(err)) if err.kind() == std::io::ErrorKind::PermissionDenied
    ));

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn recorder_controller_idle_state_and_bidi_control_rejection() {
    let mut ctrl = ScreenRecorderController::new();
    let status = ctrl.status();
    assert!(!status.active);
    assert!(status.pid.is_none());
    assert_eq!(status.elapsed_ms, 0);
    assert_eq!(status.fps, 0);
    assert!(status.output_path.is_none());
    assert!(ctrl.stop().await.expect("idle stop").is_none());

    for ch in ALL_17_BIDI {
        let target = format!("DP-1{ch}");
        let cfg = ScreenRecorderConfig {
            target: RecordTarget::Output(target),
            ..ScreenRecorderConfig::default()
        };
        let err = ctrl.start(&cfg).expect_err("bidi target must be rejected");
        assert!(matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("unsafe")));
    }
    for bad_target in ["DP-1\0", "DP-1\n", "DP-1\r", "DP-1\x7f", "-e", "../DP-1"] {
        let cfg = ScreenRecorderConfig {
            target: RecordTarget::Output(bad_target.to_string()),
            ..ScreenRecorderConfig::default()
        };
        let err = ctrl.start(&cfg).expect_err("unsafe target must be rejected");
        assert!(matches!(&err, CaptureError::CommandFailed(msg) if msg.contains("unsafe")));
    }
}
