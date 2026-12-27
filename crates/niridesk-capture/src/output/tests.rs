//! Unit tests for `niridesk-capture::output` paths, codecs, bomb guards, and OCR sanitization.

use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use niridesk_wayland::{CapturedFrame, OutputTransform, ShmPixelFormat};

use super::clipboard_ocr::{
    is_safe_abs_env_path, is_valid_mime_type, read_pipe_capped_and_drain,
    resolve_bin_in_path_env, run_command_with_timeout, run_stdin_only_with_timeout,
    sanitize_ocr_text, sanitize_status_text,
};
use super::*;
use crate::cli::SaveTarget;
use crate::error::CaptureError;
use crate::sanitize::BIDI_ALL_17;

static TEST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by `PID + AtomicU64` so cleanup runs even on assertion panic.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(stem: &str) -> Self {
        let seq = TEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-capture-{stem}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Canonical 18 non-ASCII, non-control Unicode whitespace scalars (`char::is_whitespace`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn png_ihdr_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    buf.extend_from_slice(&13u32.to_be_bytes());
    buf.extend_from_slice(b"IHDR");
    buf.extend_from_slice(&w.to_be_bytes());
    buf.extend_from_slice(&h.to_be_bytes());
    buf
}

#[test]
fn unicode_fixture_cardinalities_match_spec() {
    assert_eq!(BIDI_ALL_17.chars().count(), 17);
    assert_eq!(all_c0_c1_controls().len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(UNICODE_WS_18.iter().all(|c| c.is_whitespace() && !c.is_control()));
}

#[test]
fn ocr_language_resolver_prefers_chi_sim_plus_eng_and_falls_back_to_eng() {
    let both = parse_tesseract_list_langs(
        "List of available languages in \"/usr/share/tessdata/\" (3):\nchi_sim\neng\nosd\n",
    );
    assert_eq!(both, vec!["chi_sim", "eng", "osd"]);
    assert_eq!(resolve_ocr_language_spec(None, &both), "chi_sim+eng");

    let chi_only = vec!["chi_sim".to_string(), "osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &chi_only), "chi_sim");
    assert_eq!(resolve_ocr_language_spec(Some("chi_sim+eng"), &chi_only), "chi_sim");

    let eng_only = vec!["eng".to_string(), "osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &eng_only), "eng");
    assert_eq!(resolve_ocr_language_spec(Some("chi_sim+eng"), &eng_only), "eng");

    let jpn_osd = vec!["osd".to_string(), "jpn".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &jpn_osd), "jpn");

    let osd_only = vec!["osd".to_string()];
    assert_eq!(resolve_ocr_language_spec(None, &osd_only), "eng");

    assert_eq!(resolve_ocr_language_spec(None, &[]), "eng");
    assert_eq!(resolve_ocr_language_spec(Some("  fra + deu  "), &[]), "fra+deu");
}

#[test]
fn ocr_language_resolver_rejects_flag_injection_length_overflow_and_path_chars() {
    assert_eq!(resolve_ocr_language_spec(Some("-evil+../etc+eng"), &[]), "eng");
    assert_eq!(resolve_ocr_language_spec(Some("--psm"), &[]), "eng");
    assert_eq!(resolve_ocr_language_spec(Some("   "), &[]), "eng");

    let len_32 = "a".repeat(32);
    let len_33 = "a".repeat(33);
    assert_eq!(resolve_ocr_language_spec(Some(&len_32), &[]), len_32);
    assert_eq!(resolve_ocr_language_spec(Some(&len_33), &[]), "eng");
    assert_eq!(parse_tesseract_list_langs(&format!("{len_32}\n{len_33}\n")), vec![len_32]);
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

    let dir = TempDirGuard::new("atomic");
    let target = dir.path().join("shot.png");
    write_bytes_atomic(&target, &png_bytes).unwrap();
    assert_eq!(fs::read(&target).unwrap(), png_bytes);
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    // Overwriting keeps mode 0o600 and leaves zero `.tmp-*` siblings.
    write_bytes_atomic(&target, b"updated").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"updated");
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
    assert_ne!(default_screenshots_dir(), Path::new("/tmp/Screenshots"));
}

#[test]
fn write_bytes_atomic_rejects_empty_path_and_handles_concurrent_writes() {
    let err = write_bytes_atomic(Path::new(""), b"x").expect_err("empty path must fail");
    assert!(matches!(err, CaptureError::Io(ref e) if e.kind() == std::io::ErrorKind::InvalidInput));

    let dir = TempDirGuard::new("atomic-concurrent");
    let target = dir.path().join("race.png");
    std::thread::scope(|s| {
        for i in 0..8_u8 {
            let p = target.clone();
            s.spawn(move || {
                write_bytes_atomic(&p, &[i; 64]).expect("concurrent write_bytes_atomic ok");
            });
        }
    });
    assert_eq!(fs::read(&target).unwrap().len(), 64);
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
}

#[test]
fn png_and_pixbuf_decoders_reject_invalid_headers_and_zero_dimensions() {
    for (w, h) in [
        (0, 0),
        (0, 1),
        (1, 0),
        (16_384, 16_384),
        (8_193, 8_192),
        (u32::MAX, u32::MAX),
    ] {
        let err = png_bytes_to_surface(&png_ihdr_bytes(w, h))
            .expect_err("unsafe PNG dimensions must fail");
        match err {
            CaptureError::Image(msg) => assert!(msg.contains("safety limit"), "{w}x{h}: {msg}"),
            other => panic!("expected CaptureError::Image, got {other:?}"),
        }
    }
    assert!(png_bytes_to_surface(b"not-a-png").is_err());
    assert!(png_bytes_to_surface(b"").is_err());

    let dir = TempDirGuard::new("pgm-bomb");
    let pgm_path = dir.path().join("bomb.pgm");
    fs::write(&pgm_path, b"P5\n20000 20000\n255\n\x00").unwrap();
    let pgm_err = load_image_file_to_surface(&pgm_path).expect_err("20000x20000 PGM must fail");
    match pgm_err {
        CaptureError::Image(msg) => assert!(msg.contains("safety limit"), "unexpected: {msg}"),
        other => panic!("expected CaptureError::Image, got {other:?}"),
    }
}

#[test]
fn load_image_file_to_surface_decodes_1_channel_grayscale_pgm_without_oob_panic() {
    let dir = TempDirGuard::new("pgm-gray");
    let pgm_path = dir.path().join("gray.pgm");
    fs::write(&pgm_path, b"P5\n2 2\n255\n\x10\x80\xc0\xff").unwrap();
    let mut surf = load_image_file_to_surface(&pgm_path).expect("1-channel PGM must decode");
    assert_eq!((surf.width(), surf.height()), (2, 2));
    let stride = surf.stride() as usize;
    let data = surf.data().unwrap();
    assert_eq!(&data[0..4], &[0x10, 0x10, 0x10, 0xFF]);
    assert_eq!(&data[4..8], &[0x80, 0x80, 0x80, 0xFF]);
    assert_eq!(&data[stride..stride + 4], &[0xC0, 0xC0, 0xC0, 0xFF]);
    assert_eq!(&data[stride + 4..stride + 8], &[0xFF, 0xFF, 0xFF, 0xFF]);
}

#[test]
fn path_resolution_timestamp_and_save_target_edges() {
    for bad in ["", ".", "..", "a/b", "a\0b", "definitely-nonexistent-niridesk-bin"] {
        assert!(find_command_in_path(bad).is_none(), "expected None for {bad:?}");
        assert!(!command_in_path(bad));
    }
    assert!(command_in_path("sh"));

    let ts = format_local_timestamp(0);
    assert_eq!(ts.len(), 15);
    assert_eq!(ts.as_bytes()[8], b'_');
    assert!(ts.bytes().enumerate().all(|(i, b)| i == 8 || b.is_ascii_digit()));

    assert_eq!(resolve_save_path(&SaveTarget::None), None);
    let file_target = PathBuf::from("custom-shot.png");
    assert_eq!(resolve_save_path(&SaveTarget::Path(file_target.clone())), Some(file_target));

    let dir = TempDirGuard::new("save-target");
    let first = unique_screenshot_path(dir.path());
    assert!(first.file_name().unwrap().to_string_lossy().starts_with("Screenshot_"));
    fs::write(&first, b"exists").unwrap();
    let second = unique_screenshot_path(dir.path());
    assert_ne!(first, second);
    assert!(second.to_string_lossy().ends_with(".png"));

    let via_dir = resolve_save_path(&SaveTarget::Path(dir.path().to_path_buf())).unwrap();
    assert_eq!(via_dir.parent(), Some(dir.path()));
    let trailing = PathBuf::from(format!("{}/", dir.path().display()));
    let via_slash = resolve_save_path(&SaveTarget::Path(trailing)).unwrap();
    assert_eq!(via_slash.parent(), Some(dir.path()));
}

#[test]
fn private_runtime_or_temp_dir_enforces_0700_and_rejects_traversal() {
    let root = private_runtime_or_temp_dir("").unwrap();
    let root_meta = fs::symlink_metadata(&root).unwrap();
    assert!(root_meta.is_dir() && !root_meta.file_type().is_symlink());
    assert_eq!(root_meta.permissions().mode() & 0o077, 0);

    let dir = private_runtime_or_temp_dir("capture-unit-check").unwrap();
    let meta = fs::symlink_metadata(&dir).unwrap();
    assert!(meta.is_dir() && !meta.file_type().is_symlink());
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(meta.permissions().mode() & 0o077, 0);
    assert!(private_runtime_or_temp_dir("../escape").is_err());
    assert!(private_runtime_or_temp_dir("sub/../escape").is_err());
    assert!(private_runtime_or_temp_dir("bad\0name").is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_bytes_bounded_rejects_symlinks_dirs_and_exact_size_boundaries() {
    let dir = TempDirGuard::new("bounded");
    let empty = dir.path().join("empty.bin");
    fs::write(&empty, b"").unwrap();
    let regular = dir.path().join("small.bin");
    fs::write(&regular, b"hello").unwrap();
    let link = dir.path().join("link.bin");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    let huge = dir.path().join("huge.bin");
    fs::write(&huge, vec![0_u8; 128]).unwrap();

    assert_eq!(read_bytes_bounded(&empty, 0, true).unwrap(), b"");
    assert!(read_bytes_bounded(&regular, 0, true).is_err());
    assert_eq!(read_bytes_bounded(&regular, 5, true).unwrap(), b"hello");
    assert!(read_bytes_bounded(&regular, 4, true).is_err());
    assert!(read_bytes_bounded(&link, 64, true).is_err());
    assert_eq!(read_bytes_bounded(&link, 64, false).unwrap(), b"hello");
    assert!(read_bytes_bounded(dir.path(), 64, false).is_err());
    assert!(read_bytes_bounded(&huge, 64, true).is_err());
    assert!(read_bytes_bounded(&dir.path().join("missing.bin"), 64, true).is_err());
}

#[test]
fn read_pipe_capped_and_drain_caps_memory_while_consuming_entire_stream() {
    let mut empty = Cursor::new(&[][..]);
    assert!(read_pipe_capped_and_drain(&mut empty, 64).unwrap().is_empty());

    let input = vec![b'Z'; 20_000];
    let mut zero_cap = Cursor::new(input.as_slice());
    assert!(read_pipe_capped_and_drain(&mut zero_cap, 0).unwrap().is_empty());
    assert_eq!(zero_cap.position() as usize, input.len());

    let mut exact = Cursor::new(&input[..1024]);
    assert_eq!(read_pipe_capped_and_drain(&mut exact, 1024).unwrap().len(), 1024);

    let mut cursor = Cursor::new(input.as_slice());
    let kept = read_pipe_capped_and_drain(&mut cursor, 1024).unwrap();
    assert_eq!(kept.len(), 1024);
    assert!(kept.iter().all(|&b| b == b'Z'));
    assert_eq!(cursor.position() as usize, input.len());
}

#[test]
fn parse_tesseract_list_langs_filters_flags_bidi_and_invalid_tokens() {
    assert!(parse_tesseract_list_langs("").is_empty());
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
fn sanitize_status_and_ocr_text_strip_all_bidi_controls_and_collapse_unicode_ws() {
    let controls: String = all_c0_c1_controls().into_iter().collect();
    let ws: String = UNICODE_WS_18.iter().collect();

    // Status text strips all 17 Bidi + 65 C0/C1 controls, collapses all 18 Unicode WS into ' '.
    let dirty_status = format!("{BIDI_ALL_17}{controls}alpha{ws}\x1b[1;31;40mbeta{BIDI_ALL_17}");
    assert_eq!(sanitize_status_text(&dirty_status, 64), "alpha beta");
    assert_eq!(sanitize_status_text("\x1b[1;31", 64), "");
    assert_eq!(sanitize_status_text(&dirty_status, 0), "");
    assert_eq!(sanitize_status_text("a   b", 2), "a");
    assert_eq!(sanitize_status_text("a   b", 3), "a b");
    assert_eq!(sanitize_status_text("你好世界", 2), "你好");
    assert_eq!(sanitize_status_text("\u{202E}\u{2066}\x07\n ", 32), "");

    // Strip OSC (BEL / ST / C1 ST / unterminated), DCS/SOS/PM/APC, and non-CSI escape payloads.
    assert_eq!(sanitize_status_text("\x1b]0;title\x07ok", 64), "ok");
    assert_eq!(sanitize_status_text("\x1b]0;title\x1b\\ok", 64), "ok");
    assert_eq!(sanitize_status_text("\x1b]0;title\u{009C}ok", 64), "ok");
    assert_eq!(sanitize_status_text("\x1b]8;;https://evil.example\x1b\\click\x1b]8;;\x1b\\", 64), "click");
    assert_eq!(sanitize_status_text("\x1b]0;unterminated", 64), "");
    assert_eq!(sanitize_status_text("\x1b]0;t\x1b\x1b\\ok", 64), "ok");
    assert_eq!(sanitize_status_text("\x1bP+q544e\x1b\\d\x1bXfoo\x1b\\s\x1b^bar\x1b\\p\x1b_Ga=T\x1b\\a", 64), "dspa");
    assert_eq!(sanitize_status_text("\x1b(B\x1b)0\x1b#8\x1bc\x1b=\x1b7ok\x1b8", 64), "ok");
    assert_eq!(sanitize_status_text("\x1b\x1b[31mhi", 64), "hi");
    assert_eq!(sanitize_status_text("a\x1b\nb", 64), "a b");
    assert_eq!(sanitize_status_text("\x1b ", 64), "");

    // OCR text strips all 17 Bidi + all C0/C1 controls EXCEPT '\n' and '\t', then trims.
    let controls_no_layout: String = all_c0_c1_controls()
        .into_iter()
        .filter(|&c| c != '\n' && c != '\t')
        .collect();
    let ocr_dirty = format!("  line1{BIDI_ALL_17}{controls_no_layout}\n\tline2{BIDI_ALL_17}  ");
    assert_eq!(sanitize_ocr_text(&ocr_dirty), "line1\n\tline2");

    // OCR text also strips ANSI CSI/OSC/DCS/SOS/PM/APC/non-CSI escape sequences while keeping \n/\t.
    let ocr_ansi = "\x1b[31mred\x1b[0m\n\t\x1b]0;title\x07ok\x1b]8;;https://evil.example\x1b\\!\x1bP+q\x1b\\\x1bXfoo\x1b\\\x1b^bar\x1b\\\x1b_Ga=T\x1b\\\x1b(B";
    assert_eq!(sanitize_ocr_text(ocr_ansi), "red\n\tok!");
    assert_eq!(sanitize_ocr_text("\x1b]0;unterminated"), "");
    assert_eq!(sanitize_ocr_text("\x1b[1;31"), "");
    assert_eq!(sanitize_ocr_text("a\x1b\nb"), "a\nb");
}

#[test]
fn abs_env_and_path_resolution_reject_raw_cur_and_parent_dot_segments() {
    use std::ffi::OsStr;
    for bad in [
        "",
        "rel/path",
        "/.",
        "/..",
        "/usr/./bin",
        "/usr/bin/.",
        "/usr/../bin",
        "/usr/bin/..",
        "/usr/bin\0",
        "/usr/\nbin",
    ] {
        assert!(!is_safe_abs_env_path(OsStr::new(bad)), "expected reject for {bad:?}");
    }
    for ok in ["/usr/bin", "/usr/bin/", "/opt/.hidden/bin", "/opt/a..b/bin"] {
        assert!(is_safe_abs_env_path(OsStr::new(ok)), "expected accept for {ok:?}");
    }

    let tmp = TempDirGuard::new("path-dot");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let exe = bin_dir.join("mocktool");
    fs::write(&exe, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

    // Rust `Path::components()` normalizes internal `.`, so verify raw byte rejection directly.
    let dot_mid = format!("{}/./bin", tmp.path().display());
    let dot_end = format!("{}/.", bin_dir.display());
    let dotdot_mid = format!("{}/../bin", bin_dir.display());
    for bad_path in [dot_mid, dot_end, dotdot_mid, "bin".to_string()] {
        assert_eq!(resolve_bin_in_path_env("mocktool", OsStr::new(&bad_path)), None, "{bad_path}");
    }
    assert_eq!(resolve_bin_in_path_env("mocktool", bin_dir.as_os_str()), Some(exe));
}

#[test]
fn mime_type_validator_accepts_valid_and_rejects_flag_injection_or_bidi() {
    assert!(is_valid_mime_type("image/png"));
    assert!(is_valid_mime_type("text/plain;charset=utf-8"));
    assert!(is_valid_mime_type("application/vnd.custom+json; charset=UTF-8"));
    assert!(is_valid_mime_type("x-a!#$&^~/b-_.+"));

    let exact_128 = format!("text/{}", "a".repeat(123));
    let len_129 = format!("text/{}", "a".repeat(124));
    assert_eq!(exact_128.len(), 128);
    assert!(is_valid_mime_type(&exact_128));
    assert!(!is_valid_mime_type(&len_129));

    for bad in [
        "",
        "-c",
        "--paste-once",
        "--type=image/png",
        "image/png\n--clear",
        "image/png\u{202E}",
        "noslash",
        "a/b/c",
        "/sub",
        "top/",
        "text/plain;",
        "text/plain;badparam",
        "text/plain;=val",
        "text/plain;key=",
    ] {
        assert!(!is_valid_mime_type(bad), "expected MIME rejection for {bad:?}");
    }
    for ch in BIDI_ALL_17.chars().chain(all_c0_c1_controls()).chain(UNICODE_WS_18) {
        let candidate = format!("image/png{ch}");
        assert!(!is_valid_mime_type(&candidate), "MIME must reject U+{:04X}", ch as u32);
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
fn command_runners_reject_unsafe_program_names() {
    for bad in ["", "-", "-evil", "--clear", "rel/path", "/bin/../bin/sh", "/bin/sh\0"] {
        let err1 = run_command_with_timeout(bad, &[], None, Duration::from_millis(50), 1024)
            .expect_err("unsafe program must fail");
        assert!(err1.to_string().contains("rejected unsafe command name"), "{bad:?}: {err1}");

        let err2 = run_stdin_only_with_timeout(bad, &[], b"x", Duration::from_millis(50))
            .expect_err("unsafe stdin program must fail");
        assert!(err2.to_string().contains("rejected unsafe command name"), "{bad:?}: {err2}");
    }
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
    assert_eq!(sanitize_status_text(&String::from_utf8_lossy(&fail_err), 64), "errboom");
}
