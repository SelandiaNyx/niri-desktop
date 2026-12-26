//! Unit tests for `niridesk-stage::ffi::image_io` format sniffing, codecs, and bomb guards.

use std::ffi::{c_uchar, c_ulong};
use std::path::Path;

use niridesk_design::{ColorMode, EyeCareMode, default_preset};

use super::jpeg_webp::{TJPF_RGBA, TJSAMP_444, TjCompress2Fn, TjDestroyFn, TjFreeFn, TjHandleGuard, TjInitFn};
use super::*;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(tag);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Pure-Rust uncompressed RGBA8 PNG encoder for deterministic `libpng16` unit testing.
fn build_uncompressed_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
    for y in 0..height as usize {
        raw.push(0); // filter byte = None
        let start = y * (width as usize) * 4;
        raw.extend_from_slice(&rgba[start..start + (width as usize) * 4]);
    }

    // Single stored zlib block (CMF=0x78, FLG=0x01, BFINAL=1, BTYPE=00).
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.push(0x01);
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn unique_tmp_path(stem: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "niridesk-stage-{stem}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn sniffs_magic_bytes_accurately() {
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\n\x00"), ImageFormat::Png);
    assert_eq!(sniff_image_format(b"RIFF\x10\x00\x00\x00WEBPVP8 "), ImageFormat::Webp);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]), ImageFormat::Jpeg);
    assert_eq!(sniff_image_format(b"not an image"), ImageFormat::Unknown);
}

#[test]
fn decodes_real_png_fixture_via_libpng16() {
    let mut pixels = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4u8 {
        for x in 0..4u8 {
            pixels.extend_from_slice(&[x * 60, y * 60, 180, 255]);
        }
    }
    let png_bytes = build_uncompressed_png(4, 4, &pixels);
    let tmp_path = unique_tmp_path("test", "png");
    std::fs::write(&tmp_path, &png_bytes).expect("write fixture png");

    let decoded = decode_image_file(&tmp_path).expect("decode png via libpng16");
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(decoded.width, 4);
    assert_eq!(decoded.height, 4);
    assert_eq!(decoded.rgba, pixels);
}

#[test]
fn missing_file_returns_clean_error() {
    let missing = std::env::temp_dir().join("niridesk-stage-definitely-missing-file.png");
    let err = decode_image_file(&missing).expect_err("missing file must fail cleanly");
    assert!(err.contains("failed to open"));
}

#[test]
fn procedural_wallpaper_has_expected_size_and_variance() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let img = generate_procedural_wallpaper_rgba(128, 72, &theme);
    assert_eq!(img.width, 128);
    assert_eq!(img.height, 72);
    assert_eq!(img.rgba.len(), 128 * 72 * 4);

    let first = &img.rgba[0..4];
    let has_variance = img
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px.as_slice() != first);
    assert!(has_variance, "procedural wallpaper must contain tonal variance");
    assert!(img.rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
}

#[test]
fn supported_extension_filter_accepts_png_jpeg_webp_only() {
    for ok in ["a.png", "b.JPG", "c.jpeg", "/x/d.WeBp"] {
        assert!(is_supported_static_image_path(Path::new(ok)), "{ok}");
    }
    for no in ["a.svg", "b.gif", "c.avif", "d.jxl", "e.mp4", "noext"] {
        assert!(!is_supported_static_image_path(Path::new(no)), "{no}");
    }
}

#[test]
fn decodes_real_jpeg_fixture_via_libturbojpeg() {
    let lib = DynLib::open("libturbojpeg.so.0").expect("libturbojpeg.so.0 must be installed");
    // SAFETY: Signatures match `/usr/include/turbojpeg.h` on x86_64 Linux.
    let (init_cmp, cmp2, tj_free, destroy): (TjInitFn, TjCompress2Fn, TjFreeFn, TjDestroyFn) =
        unsafe {
            (
                lib.symbol_fn("tjInitCompress").unwrap(),
                lib.symbol_fn("tjCompress2").unwrap(),
                lib.symbol_fn("tjFree").unwrap(),
                lib.symbol_fn("tjDestroy").unwrap(),
            )
        };

    let src: [u8; 16] = [
        220, 40, 40, 255, // top-left red
        40, 220, 40, 255, // top-right green
        40, 60, 220, 255, // bottom-left blue
        220, 220, 220, 255, // bottom-right white
    ];
    // SAFETY: `tjInitCompress` takes no arguments and returns NULL on failure.
    let handle = unsafe { init_cmp() };
    assert!(!handle.is_null());
    let guard = TjHandleGuard {
        handle,
        destroy_fn: destroy,
    };
    let mut jpeg_ptr: *mut c_uchar = std::ptr::null_mut();
    let mut jpeg_size: c_ulong = 0;
    // SAFETY: `src` is a valid 2x2 tightly packed RGBA8 buffer (pitch=8); output pointers are locals.
    let rc = unsafe {
        cmp2(
            guard.handle,
            src.as_ptr(),
            2,
            8,
            2,
            TJPF_RGBA,
            &mut jpeg_ptr,
            &mut jpeg_size,
            TJSAMP_444,
            98,
            0,
        )
    };
    assert_eq!(rc, 0);
    assert!(!jpeg_ptr.is_null() && jpeg_size > 0);
    // SAFETY: `tjCompress2` allocated `jpeg_size` bytes in `jpeg_ptr` freed by `tjFree`.
    let jpeg_bytes = unsafe { std::slice::from_raw_parts(jpeg_ptr, jpeg_size as usize) }.to_vec();
    // SAFETY: `jpeg_ptr` was allocated by `tjCompress2` and is no longer referenced.
    unsafe { tj_free(jpeg_ptr) };
    drop(guard);

    let tmp_path = unique_tmp_path("test", "jpg");
    std::fs::write(&tmp_path, &jpeg_bytes).expect("write fixture jpeg");

    let decoded = load_static_image_rgba(&tmp_path).expect("decode jpeg via libturbojpeg");
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(decoded.width, 2);
    assert_eq!(decoded.height, 2);
    assert_eq!(decoded.rgba.len(), 16);
    for (got, want) in decoded.rgba.as_chunks::<4>().0.iter().zip(src.as_chunks::<4>().0) {
        assert_eq!(got[3], 255, "decoded JPEG alpha must be opaque");
        for ch in 0..3 {
            let diff = got[ch].abs_diff(want[ch]);
            assert!(diff <= 20, "channel {ch} mismatch: got={got:?} want={want:?}");
        }
    }
}

#[test]
fn rejects_oversized_webp_header_before_decoding() {
    // Minimal 30-byte RIFF/WEBP/VP8X container advertising 16384x16384 (256 MP > 64 MP cap).
    let mut webp = Vec::with_capacity(30);
    webp.extend_from_slice(b"RIFF");
    webp.extend_from_slice(&22u32.to_le_bytes());
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(b"VP8X");
    webp.extend_from_slice(&10u32.to_le_bytes());
    webp.extend_from_slice(&[0u8; 4]); // flags
    webp.extend_from_slice(&[0xFF, 0x3F, 0x00]); // canvas width - 1 = 16383
    webp.extend_from_slice(&[0xFF, 0x3F, 0x00]); // canvas height - 1 = 16383
    assert_eq!(webp.len(), 30);

    let tmp_path = unique_tmp_path("webp-bomb", "webp");
    std::fs::write(&tmp_path, &webp).expect("write synthetic oversized webp header");
    let err = decode_image_file(&tmp_path)
        .expect_err("16384x16384 WebP header must be rejected before decoding");
    let _ = std::fs::remove_file(&tmp_path);
    assert!(
        err.contains("exceed safety limit"),
        "unexpected error for oversized WebP header: {err}"
    );
}

#[test]
fn rejects_oversized_png_ihdr_before_allocating_pixels() {
    // Minimal valid-CRC PNG advertising 16384x16384 RGBA (256 MP > 64 MP cap).
    let mut png = Vec::with_capacity(64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&16_384u32.to_be_bytes());
    ihdr.extend_from_slice(&16_384u32.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &[]);
    push_png_chunk(&mut png, b"IEND", &[]);

    let tmp_path = unique_tmp_path("png-bomb", "png");
    std::fs::write(&tmp_path, &png).expect("write synthetic oversized png header");
    let err = decode_image_file(&tmp_path)
        .expect_err("16384x16384 PNG header must be rejected before allocating pixels");
    let _ = std::fs::remove_file(&tmp_path);
    assert!(
        err.contains("exceed safety limit"),
        "unexpected error for oversized PNG header: {err}"
    );
}

#[test]
fn unknown_format_fails_cleanly_without_codec_dispatch() {
    let tmp_path = unique_tmp_path("unsupported", "svg");
    std::fs::write(&tmp_path, b"<svg></svg>").expect("write synthetic svg");
    let err = load_static_image_rgba(&tmp_path)
        .expect_err("unsupported format must fail cleanly");
    let _ = std::fs::remove_file(&tmp_path);
    assert!(
        err.contains("unsupported static image format"),
        "unexpected error for unsupported format: {err}"
    );
}

#[test]
fn rejects_non_regular_directory_paths_without_blocking() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "niridesk-stage-dir-test-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let hdr_err = read_header(&tmp_dir, 16)
        .expect_err("read_header must reject directories");
    let body_err = read_bounded_file(&tmp_dir)
        .expect_err("read_bounded_file must reject directories");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(hdr_err.contains("non-regular image file"), "unexpected: {hdr_err}");
    assert!(body_err.contains("non-regular image file"), "unexpected: {body_err}");
}

#[test]
fn sniffs_magic_bytes_handles_exact_minimum_and_truncated_headers() {
    assert_eq!(sniff_image_format(&[]), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\n"), ImageFormat::Png);

    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WEB"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WAVE"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WEBP"), ImageFormat::Webp);

    assert_eq!(sniff_image_format(&[0xFF, 0xD8]), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF]), ImageFormat::Jpeg);
}

#[test]
fn supported_extension_filter_handles_dotfiles_and_directory_dots() {
    assert!(!is_supported_static_image_path(Path::new(".png")));
    assert!(!is_supported_static_image_path(Path::new("a.")));
    assert!(!is_supported_static_image_path(Path::new("dir.png/file")));
    assert!(is_supported_static_image_path(Path::new("dir.png/file.JPEG")));
}

#[test]
fn load_static_image_handles_empty_files_and_short_header_reads() {
    let unknown_path = unique_tmp_path("empty-unknown", "bin");
    std::fs::write(&unknown_path, b"").expect("write empty bin");
    let unknown_err = load_static_image_rgba(&unknown_path)
        .expect_err("empty unknown file must return unsupported format error");
    let _ = std::fs::remove_file(&unknown_path);
    assert!(
        unknown_err.contains("unsupported static image format"),
        "unexpected error for empty unknown file: {unknown_err}"
    );

    let png_path = unique_tmp_path("empty-png", "PNG");
    std::fs::write(&png_path, b"").expect("write empty png");
    let zero_hdr = read_header(&png_path, 0).expect("zero-length header read succeeds");
    let png_err = decode_image_file(&png_path)
        .expect_err("empty .PNG file must fail cleanly in decoder");
    let _ = std::fs::remove_file(&png_path);
    assert!(zero_hdr.is_empty());
    assert!(
        !png_err.contains("unsupported static image format"),
        "uppercase .PNG fallback should dispatch to PNG codec, got: {png_err}"
    );

    let short_path = unique_tmp_path("short-hdr", "dat");
    std::fs::write(&short_path, [1u8, 2, 3, 4]).expect("write short file");
    let short_hdr = read_header(&short_path, 16).expect("short header read succeeds");
    let _ = std::fs::remove_file(&short_path);
    assert_eq!(short_hdr, vec![1u8, 2, 3, 4]);
}
