//! Unit tests for `niridesk-capture::output` paths, codecs, bomb guards, and OCR sanitization.

use std::env;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use super::clipboard_ocr::read_pipe_capped_and_drain;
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
