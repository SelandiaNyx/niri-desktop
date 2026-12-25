//! Unit tests for `niridesk-capture::output` paths, codecs, bomb guards, and OCR sanitization.

use std::env;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use super::clipboard_ocr::{
    is_valid_mime_type, read_pipe_capped_and_drain, run_command_with_timeout,
    run_stdin_only_with_timeout, sanitize_ocr_text, sanitize_status_text,
};
use super::*;
use crate::error::CaptureError;

fn unique_tmp_file(stem: &str, ext: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "niridesk-capture-{stem}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn ocr_language_resolver_prefers_chi_sim_plus_eng_and_falls_back_to_eng() {
    let both = parse_tesseract_list_langs(
        "List of available languages in \"/usr/share/tessdata/\" (3):\nchi_sim\neng\nosd\n",
    );
    assert_eq!(both, vec!["chi_sim", "eng", "osd"]);
    assert_eq!(resolve_ocr_language_spec(None, &both), "chi_sim+eng");

    let eng_only = vec!["eng".to_string(), "osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &eng_only), "eng");
    assert_eq!(
        resolve_ocr_language_spec(Some("chi_sim+eng"), &eng_only),
        "eng"
    );
}

#[test]
fn ocr_language_resolver_rejects_flag_injection_and_path_chars() {
    assert_eq!(
        resolve_ocr_language_spec(Some("-evil+../etc+eng"), &[]),
        "eng"
    );
    assert_eq!(resolve_ocr_language_spec(Some("--psm"), &[]), "eng");
}

#[test]
fn png_round_trip_and_atomic_write_preserve_exact_pixels() {
    let frame = CapturedFrame {
        width: 4,
        height: 2,
        rgba: vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255, // row 0
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 200, 210, 220, 255, // row 1
        ],
        logical_x: 0,
        logical_y: 0,
        logical_width: 4,
        logical_height: 2,
        scale: 1.0,
        output_name: Some("TEST".into()),
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    };

    let surf = captured_frame_to_surface(&frame).unwrap();
    let png_bytes = surface_to_png_bytes(&surf).unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let mut decoded = png_bytes_to_surface(&png_bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (4, 2));
    let stride = decoded.stride() as usize;
    let data = decoded.data().unwrap();
    // Pixel (0, 0) is red: Cairo ARgb32 little-endian [B=0, G=0, R=255, A=255]
    assert_eq!(&data[0..4], &[0, 0, 255, 255]);
    // Pixel (3, 1) is (200, 210, 220, 255) -> [220, 210, 200, 255]
    let off = stride + 3 * 4;
    assert_eq!(&data[off..off + 4], &[220, 210, 200, 255]);

    let dir = env::temp_dir().join(format!(
        "niridesk-capture-atomic-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let target = dir.join("shot.png");
    write_bytes_atomic(&target, &png_bytes).unwrap();
    assert_eq!(fs::read(&target).unwrap(), png_bytes);
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    assert_ne!(default_screenshots_dir(), Path::new("/tmp/Screenshots"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn png_and_pixbuf_decoders_reject_decompression_bombs_before_allocation() {
    let mut png_hdr = Vec::with_capacity(24);
    png_hdr.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_hdr.extend_from_slice(&13u32.to_be_bytes());
    png_hdr.extend_from_slice(b"IHDR");
    png_hdr.extend_from_slice(&16_384u32.to_be_bytes());
    png_hdr.extend_from_slice(&16_384u32.to_be_bytes());
    let png_err = png_bytes_to_surface(&png_hdr).expect_err("16384x16384 PNG must fail");
    match png_err {
        CaptureError::Image(msg) => assert!(msg.contains("safety limit"), "unexpected: {msg}"),
        other => panic!("expected CaptureError::Image, got {other:?}"),
    }

    let pgm_path = unique_tmp_file("pgm-bomb", "pgm");
    fs::write(&pgm_path, b"P5\n20000 20000\n255\n\x00").unwrap();
    let pgm_err = load_image_file_to_surface(&pgm_path).expect_err("20000x20000 PGM must fail");
    let _ = fs::remove_file(&pgm_path);
    match pgm_err {
        CaptureError::Image(msg) => assert!(msg.contains("safety limit"), "unexpected: {msg}"),
        other => panic!("expected CaptureError::Image, got {other:?}"),
    }
}

#[test]
fn load_image_file_to_surface_decodes_1_channel_grayscale_pgm_without_oob_panic() {
    let pgm_path = unique_tmp_file("pgm-gray", "pgm");
    fs::write(&pgm_path, b"P5\n2 2\n255\n\x10\x80\xc0\xff").unwrap();
    let mut surf = load_image_file_to_surface(&pgm_path).expect("1-channel PGM must decode");
    let _ = fs::remove_file(&pgm_path);
    assert_eq!((surf.width(), surf.height()), (2, 2));
    let stride = surf.stride() as usize;
    let data = surf.data().unwrap();
    assert_eq!(&data[0..4], &[0x10, 0x10, 0x10, 0xFF]);
    assert_eq!(&data[4..8], &[0x80, 0x80, 0x80, 0xFF]);
    assert_eq!(&data[stride..stride + 4], &[0xC0, 0xC0, 0xC0, 0xFF]);
    assert_eq!(&data[stride + 4..stride + 8], &[0xFF, 0xFF, 0xFF, 0xFF]);
}

#[test]
fn private_runtime_or_temp_dir_enforces_0700_and_rejects_traversal() {
    let dir = private_runtime_or_temp_dir("capture-unit-check").unwrap();
    let meta = fs::symlink_metadata(&dir).unwrap();
    assert!(meta.is_dir() && !meta.file_type().is_symlink());
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(meta.permissions().mode() & 0o077, 0);
    assert!(private_runtime_or_temp_dir("../escape").is_err());
    assert!(private_runtime_or_temp_dir("bad\0name").is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_bytes_bounded_rejects_symlinks_dirs_and_oversized() {
    let dir = env::temp_dir().join(format!(
        "niridesk-capture-bounded-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let regular = dir.join("small.bin");
    fs::write(&regular, b"hello").unwrap();
    let link = dir.join("link.bin");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    let huge = dir.join("huge.bin");
    fs::write(&huge, vec![0_u8; 128]).unwrap();

    assert_eq!(read_bytes_bounded(&regular, 64, true).unwrap(), b"hello");
    assert!(read_bytes_bounded(&link, 64, true).is_err());
    assert_eq!(read_bytes_bounded(&link, 64, false).unwrap(), b"hello");
    assert!(read_bytes_bounded(&dir, 64, false).is_err());
    assert!(read_bytes_bounded(&huge, 64, true).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_pipe_capped_and_drain_caps_memory_while_consuming_entire_stream() {
    let input = vec![b'Z'; 20_000];
    let mut cursor = Cursor::new(input.as_slice());
    let kept = read_pipe_capped_and_drain(&mut cursor, 1024).unwrap();
    assert_eq!(kept.len(), 1024);
    assert!(kept.iter().all(|&b| b == b'Z'));
    assert_eq!(cursor.position() as usize, input.len());
}

#[test]
fn parse_tesseract_list_langs_filters_flags_bidi_and_invalid_tokens() {
    let raw = concat!(
        "List of available languages in \"/usr/share/tessdata/\" (6):\n",
        "-evil\n",
        "--psm\n",
        "../etc/passwd\n",
        "\u{202E}eng\u{0007}\n",
        "\x1b[31mchi_sim\n",
        "chi_sim\n",
        "eng\n",
        "eng\n",
        "osd\n",
    );
    assert_eq!(parse_tesseract_list_langs(raw), vec!["chi_sim", "eng", "osd"]);
}

#[test]
fn sanitize_status_and_ocr_text_strip_bidi_ansi_and_controls() {
    let dirty = "  \u{202E}err\x1b[31m\x07\r\n\t\u{2066}boom\u{2069}\u{061C}\u{200F}\x00\x7f  ";
    assert_eq!(sanitize_status_text(dirty, 64), "err boom");
    assert_eq!(sanitize_status_text(dirty, 0), "");
    assert_eq!(sanitize_status_text("a   b", 2), "a");
    assert_eq!(sanitize_status_text("a   b", 3), "a b");
    assert_eq!(sanitize_status_text("\u{202E}\u{2066}\x07\n ", 32), "");

    let ocr_dirty = "  line1\u{202E}\r\n\tline2\u{2066}\x07\x00  ";
    assert_eq!(sanitize_ocr_text(ocr_dirty), "line1\n\tline2");
}

#[test]
fn mime_type_validator_accepts_valid_and_rejects_flag_injection_or_bidi() {
    assert!(is_valid_mime_type("image/png"));
    assert!(is_valid_mime_type("text/plain;charset=utf-8"));
    assert!(is_valid_mime_type("application/vnd.custom+json; charset=UTF-8"));

    let too_long = format!("text/{}", "a".repeat(130));
    for bad in [
        "",
        "-c",
        "--paste-once",
        "--type=image/png",
        "image/png\n--clear",
        "image/png\u{202E}",
        "noslash",
        "a/b/c",
        "text/plain;",
        "text/plain;badparam",
        too_long.as_str(),
    ] {
        assert!(!is_valid_mime_type(bad), "expected MIME rejection for {bad:?}");
    }
}

#[test]
fn copy_bytes_to_wl_clipboard_rejects_flag_like_or_bidi_mime_without_spawning() {
    let flag_err = copy_bytes_to_wl_clipboard("--paste-once", b"x")
        .expect_err("flag-like MIME must be rejected");
    assert!(
        matches!(flag_err, CaptureError::CommandFailed(ref m) if m.contains("rejected unsafe clipboard MIME type")),
        "unexpected error: {flag_err:?}"
    );

    let bidi_err = copy_bytes_to_wl_clipboard("image/png\u{202E}", b"x")
        .expect_err("bidi MIME must be rejected");
    let bidi_msg = bidi_err.to_string();
    assert!(bidi_msg.contains("rejected unsafe clipboard MIME type"));
    assert!(!bidi_msg.contains('\u{202E}'));
}

#[test]
fn command_runners_reject_leading_dash_program_names() {
    let err1 = run_command_with_timeout("-evil", &[], None, Duration::from_millis(50), 1024)
        .expect_err("leading-dash program must fail");
    assert!(err1.to_string().contains("rejected unsafe command name"));

    let err2 = run_stdin_only_with_timeout("--clear", &[], b"x", Duration::from_millis(50))
        .expect_err("leading-dash stdin program must fail");
    assert!(err2.to_string().contains("rejected unsafe command name"));
}

#[test]
fn command_runners_enforce_timeout_kill_and_sanitize_stderr() {
    let started = Instant::now();
    let timeout_err = run_command_with_timeout(
        "/bin/sh",
        &["-c", "sleep 10"],
        None,
        Duration::from_millis(100),
        1024,
    )
    .expect_err("hanging child must time out");
    assert!(timeout_err.to_string().contains("timed out"));
    assert!(started.elapsed() < Duration::from_secs(2));

    let started_stdin = Instant::now();
    let stdin_timeout_err = run_stdin_only_with_timeout(
        "/bin/sh",
        &["-c", "sleep 10"],
        b"payload",
        Duration::from_millis(100),
    )
    .expect_err("hanging stdin child must time out");
    assert!(stdin_timeout_err.to_string().contains("timed out"));
    assert!(started_stdin.elapsed() < Duration::from_secs(2));

    let (ok_status, ok_out, _) = run_command_with_timeout(
        "/bin/sh",
        &["-c", "printf 'ok\\n'"],
        None,
        Duration::from_secs(2),
        1024,
    )
    .expect("short shell command should succeed");
    assert!(ok_status.success());
    assert_eq!(ok_out, b"ok\n");

    let (fail_status, _, fail_err) = run_command_with_timeout(
        "/bin/sh",
        &["-c", "cat >&2; exit 3"],
        Some("err\u{202E}\x1b[31mboom\n".as_bytes()),
        Duration::from_secs(2),
        1024,
    )
    .expect("failing shell command should return exit status");
    assert!(!fail_status.success());
    assert_eq!(
        sanitize_status_text(&String::from_utf8_lossy(&fail_err), 64),
        "errboom"
    );
}
