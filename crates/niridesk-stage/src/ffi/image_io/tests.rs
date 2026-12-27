//! Unit tests for `niridesk-stage::ffi::image_io` format sniffing, codecs, and bomb guards.

use std::ffi::{c_uchar, c_ulong};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{ColorMode, EyeCareMode, default_preset};

use super::jpeg_webp::{TJPF_RGBA, TJSAMP_444, TjCompress2Fn, TjDestroyFn, TjFreeFn, TjHandleGuard, TjInitFn};
use super::*;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID + atomic sequence for panic-safe cleanup.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(stem: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-stage-{stem}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.file(name);
        std::fs::write(&p, bytes).expect("write temp fixture file");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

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

/// Minimal valid-CRC PNG header fixture with arbitrary dimensions (no pixel payload).
fn build_png_header_only(width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::with_capacity(64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &[]);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

/// Minimal 30-byte RIFF/WEBP/VP8X header fixture encoding 24-bit `width-1` and `height-1`.
fn build_webp_vp8x_header(width: u32, height: u32) -> Vec<u8> {
    let w_m1 = (width - 1).to_le_bytes();
    let h_m1 = (height - 1).to_le_bytes();
    let mut webp = Vec::with_capacity(30);
    webp.extend_from_slice(b"RIFF");
    webp.extend_from_slice(&22u32.to_le_bytes());
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(b"VP8X");
    webp.extend_from_slice(&10u32.to_le_bytes());
    webp.extend_from_slice(&[0u8; 4]);
    webp.extend_from_slice(&w_m1[..3]);
    webp.extend_from_slice(&h_m1[..3]);
    assert_eq!(webp.len(), 30);
    webp
}

fn encode_test_jpeg_2x2(src: &[u8; 16]) -> Vec<u8> {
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
    jpeg_bytes
}

#[test]
fn sniffs_magic_bytes_accurately() {
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\n\x00"), ImageFormat::Png);
    assert_eq!(sniff_image_format(b"RIFF\x10\x00\x00\x00WEBPVP8 "), ImageFormat::Webp);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]), ImageFormat::Jpeg);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE1]), ImageFormat::Jpeg);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xDB]), ImageFormat::Jpeg);
    assert_eq!(sniff_image_format(b"not an image"), ImageFormat::Unknown);
}

#[test]
fn sniffs_magic_bytes_handles_exact_minimum_truncated_and_near_miss_headers() {
    assert_eq!(sniff_image_format(&[]), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x88PNG\r\n\x1a\n"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\r"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\n"), ImageFormat::Png);

    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WEB"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WAVE"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFX\x00\x00\x00\x00WEBP"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WEBp"), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(b"RIFF\x00\x00\x00\x00WEBP"), ImageFormat::Webp);

    assert_eq!(sniff_image_format(&[0xFF, 0xD8]), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFE]), ImageFormat::Unknown);
    assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF]), ImageFormat::Jpeg);
}

#[test]
fn decodes_real_png_fixture_via_libpng16() {
    let dir = TempDir::new("png-ok");
    let mut pixels = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4u8 {
        for x in 0..4u8 {
            pixels.extend_from_slice(&[x * 60, y * 60, 180, 255]);
        }
    }
    let tmp_path = dir.write("test.png", &build_uncompressed_png(4, 4, &pixels));
    let decoded = decode_image_file(&tmp_path).expect("decode png via libpng16");

    assert_eq!(decoded.width, 4);
    assert_eq!(decoded.height, 4);
    assert_eq!(decoded.rgba, pixels);

    // 1x1 minimum valid PNG boundary.
    let one_px = [12u8, 34, 56, 200];
    let one_path = dir.write("one.png", &build_uncompressed_png(1, 1, &one_px));
    let one_decoded = decode_image_file(&one_path).expect("decode 1x1 png");
    assert_eq!(one_decoded.width, 1);
    assert_eq!(one_decoded.height, 1);
    assert_eq!(one_decoded.rgba, one_px);
}

#[test]
fn magic_bytes_take_precedence_over_mismatched_extension() {
    let dir = TempDir::new("magic-override");
    let px = [255u8, 0, 128, 255];
    let path = dir.write("actually_png.bin", &build_uncompressed_png(1, 1, &px));
    let decoded = load_static_image_rgba(&path).expect("PNG magic should decode despite .bin ext");
    assert_eq!(decoded.width, 1);
    assert_eq!(decoded.height, 1);
    assert_eq!(decoded.rgba, px);
}

#[test]
fn missing_file_returns_clean_error() {
    let dir = TempDir::new("missing");
    let missing = dir.file("definitely-missing-file.png");
    let err = decode_image_file(&missing).expect_err("missing file must fail cleanly");
    assert!(err.contains("failed to open"), "unexpected: {err}");
}

#[test]
fn procedural_wallpaper_has_expected_size_variance_and_clamps_bounds() {
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Standard, false);

    let img = generate_procedural_wallpaper_rgba(128, 72, &dark);
    assert_eq!(img.width, 128);
    assert_eq!(img.height, 72);
    assert_eq!(img.rgba.len(), 128 * 72 * 4);

    let first = &img.rgba[0..4];
    assert!(
        img.rgba.as_chunks::<4>().0.iter().any(|px| px.as_slice() != first),
        "procedural wallpaper must contain tonal variance"
    );
    assert!(img.rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

    // Deterministic for identical inputs.
    let img2 = generate_procedural_wallpaper_rgba(128, 72, &dark);
    assert_eq!(img, img2);

    // Theme polarity changes generated pixels.
    let light_img = generate_procedural_wallpaper_rgba(128, 72, &light);
    assert_ne!(img.rgba, light_img.rgba);

    // Zero dimensions clamp to 1; oversized dimensions clamp to 4096.
    let z = generate_procedural_wallpaper_rgba(0, 0, &dark);
    assert_eq!((z.width, z.height, z.rgba.len()), (1, 1, 4));
    assert_eq!(z.rgba[3], 255);

    let z_w = generate_procedural_wallpaper_rgba(0, 5, &dark);
    assert_eq!((z_w.width, z_w.height, z_w.rgba.len()), (1, 5, 20));

    let z_h = generate_procedural_wallpaper_rgba(5, 0, &dark);
    assert_eq!((z_h.width, z_h.height, z_h.rgba.len()), (5, 1, 20));

    let wide = generate_procedural_wallpaper_rgba(u32::MAX, 1, &dark);
    assert_eq!((wide.width, wide.height, wide.rgba.len()), (4096, 1, 4096 * 4));
}

#[test]
fn supported_extension_filter_accepts_png_jpeg_webp_only() {
    for ok in ["a.png", "b.JPG", "c.jpeg", "/x/d.WeBp", "a.txt.png", "dir.png/file.JPEG"] {
        assert!(is_supported_static_image_path(Path::new(ok)), "{ok}");
    }
    for no in [
        "a.svg",
        "b.gif",
        "c.avif",
        "d.jxl",
        "e.mp4",
        "f.bmp",
        "g.tiff",
        "noext",
        ".png",
        "a.",
        "dir.png/file",
        "a.png.txt",
        "a.png ",
    ] {
        assert!(!is_supported_static_image_path(Path::new(no)), "{no}");
    }
    // Non-UTF-8 extension must return false without panicking.
    let non_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"bad.\xff\xfe"));
    assert!(!is_supported_static_image_path(non_utf8));
}

#[test]
fn decodes_real_jpeg_fixture_via_libturbojpeg() {
    let dir = TempDir::new("jpeg-ok");
    let src: [u8; 16] = [
        220, 40, 40, 255, // top-left red
        40, 220, 40, 255, // top-right green
        40, 60, 220, 255, // bottom-left blue
        220, 220, 220, 255, // bottom-right white
    ];
    let tmp_path = dir.write("test.jpg", &encode_test_jpeg_2x2(&src));

    let decoded = load_static_image_rgba(&tmp_path).expect("decode jpeg via libturbojpeg");
    let direct = decode_jpeg_rgba_via_turbojpeg(&tmp_path).expect("direct turbojpeg decode");
    assert_eq!(decoded, direct);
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
fn rejects_oversized_and_malformed_webp_headers_before_decoding() {
    let dir = TempDir::new("webp-guards");
    // 16384x16384 = 256 MP > 64 MP cap.
    let bomb = dir.write("bomb.webp", &build_webp_vp8x_header(16_384, 16_384));
    let err = decode_image_file(&bomb)
        .expect_err("16384x16384 WebP header must be rejected before decoding");
    assert!(err.contains("exceed safety limit"), "unexpected: {err}");

    // Just over exact 64 MP boundary: 8193 * 8192 = 67_117_056 > 67_108_864.
    let edge = dir.write("edge.webp", &build_webp_vp8x_header(8193, 8192));
    let edge_err = decode_image_file(&edge)
        .expect_err("8193x8192 WebP header must exceed 64 MP cap");
    assert!(edge_err.contains("exceed safety limit"), "unexpected: {edge_err}");

    // Truncated RIFF/WEBP header without chunk payload.
    let trunc = dir.write("trunc.webp", b"RIFF\x04\x00\x00\x00WEBP");
    let trunc_err = decode_image_file(&trunc)
        .expect_err("truncated WebP must fail cleanly");
    assert!(trunc_err.contains("invalid WebP header"), "unexpected: {trunc_err}");
}

#[test]
fn rejects_oversized_zero_dim_and_malformed_png_inputs() {
    let dir = TempDir::new("png-guards");
    let bomb = dir.write("bomb.png", &build_png_header_only(16_384, 16_384));
    let err = decode_image_file(&bomb)
        .expect_err("16384x16384 PNG header must be rejected before allocating pixels");
    assert!(err.contains("exceed safety limit"), "unexpected: {err}");

    // Zero-dimension PNG IHDR must fail cleanly.
    let zero_w = dir.write("zero-w.png", &build_png_header_only(0, 4));
    assert!(decode_image_file(&zero_w).is_err());

    // Magic header only (truncated before IHDR).
    let trunc = dir.write("trunc.png", b"\x89PNG\r\n\x1a\n");
    let trunc_err = decode_image_file(&trunc)
        .expect_err("truncated PNG must fail cleanly");
    assert!(trunc_err.contains("libpng begin_read failed"), "unexpected: {trunc_err}");

    // Direct empty-slice call to png_codec.
    let empty_err = png_codec::decode_png_bytes(&[], Path::new("mem.png"))
        .expect_err("empty PNG bytes must fail");
    assert!(empty_err.contains("empty PNG data"), "unexpected: {empty_err}");
}

#[test]
fn rejects_malformed_jpeg_and_unknown_format_cleanly() {
    let dir = TempDir::new("jpeg-unknown");
    let trunc_jpg = dir.write("trunc.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
    let jpg_err = load_static_image_rgba(&trunc_jpg)
        .expect_err("truncated JPEG must fail cleanly");
    assert!(jpg_err.contains("header decode failed"), "unexpected: {jpg_err}");

    let missing_jpg = dir.file("missing.jpg");
    assert!(decode_jpeg_rgba_via_turbojpeg(&missing_jpg).is_err());

    let svg = dir.write("unsupported.svg", b"<svg></svg>");
    let svg_err = load_static_image_rgba(&svg)
        .expect_err("unsupported format must fail cleanly");
    assert!(svg_err.contains("unsupported static image format"), "unexpected: {svg_err}");
}

#[test]
fn rejects_non_regular_directories_and_follows_valid_symlinks() {
    let dir = TempDir::new("fs-kinds");
    let sub = dir.file("subdir");
    std::fs::create_dir_all(&sub).expect("create subdir");

    let hdr_err = read_header(&sub, 16).expect_err("read_header must reject directories");
    let body_err = read_bounded_file(&sub).expect_err("read_bounded_file must reject directories");
    assert!(hdr_err.contains("non-regular image file"), "unexpected: {hdr_err}");
    assert!(body_err.contains("non-regular image file"), "unexpected: {body_err}");

    let dir_link = dir.file("link_to_dir");
    symlink(&sub, &dir_link).expect("create symlink to dir");
    assert!(
        read_header(&dir_link, 16)
            .expect_err("symlink to dir must be rejected")
            .contains("non-regular image file")
    );

    let px = [10u8, 20, 30, 255];
    let target = dir.write("real.png", &build_uncompressed_png(1, 1, &px));
    let file_link = dir.file("link_to_png.png");
    symlink(&target, &file_link).expect("create symlink to png");
    let decoded = load_static_image_rgba(&file_link).expect("symlink to regular PNG must decode");
    assert_eq!(decoded.rgba, px);
}

#[test]
fn load_static_image_handles_empty_files_and_header_read_lengths() {
    let dir = TempDir::new("empty-short");

    let unknown_path = dir.write("empty.bin", b"");
    let unknown_err = load_static_image_rgba(&unknown_path)
        .expect_err("empty unknown file must return unsupported format error");
    assert!(
        unknown_err.contains("unsupported static image format"),
        "unexpected: {unknown_err}"
    );

    for (name, ext_label) in [
        ("empty.PNG", "PNG"),
        ("empty.jpg", "JPEG"),
        ("empty.jpeg", "JPEG"),
        ("empty.webp", "WebP"),
    ] {
        let p = dir.write(name, b"");
        let err = decode_image_file(&p).expect_err("empty image file must fail in codec");
        assert!(
            !err.contains("unsupported static image format"),
            "{ext_label} fallback should dispatch to codec, got: {err}"
        );
    }

    let short_path = dir.write("short.dat", &[1u8, 2, 3, 4, 5, 6]);
    assert!(read_header(&short_path, 0).expect("zero-length header read").is_empty());
    assert_eq!(read_header(&short_path, 3).expect("partial header read"), vec![1, 2, 3]);
    assert_eq!(read_header(&short_path, 16).expect("oversized header read"), vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(read_bounded_file(&short_path).expect("bounded file read"), vec![1, 2, 3, 4, 5, 6]);
}

#[test]
fn probe_image_codecs_reports_all_three_expected_sonames() {
    let report = probe_image_codecs();
    let names: Vec<&str> = report.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, vec!["libpng16.so.16", "libturbojpeg.so.0", "libwebp.so.7"]);
}
