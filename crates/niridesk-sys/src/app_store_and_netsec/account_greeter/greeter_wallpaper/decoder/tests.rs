//! Deterministic frame tests and an opt-in round trip with the locally
//! built Studio binary. No photos, normal session or display are required.

use super::*;

// Hand-built 2×1 RGBA PNG. First pixel opaque, second fully transparent.
// A tEXt entry contains the sentinel "private", absent from public bytes.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 244, 34, 127, 138, 0, 0, 0, 9, 116, 69, 88, 116, 65, 0, 112, 114, 105, 118, 97, 116, 101,
    102, 165, 128, 24, 0, 0, 0, 20, 73, 68, 65, 84, 120, 1, 1, 9, 0, 246, 255, 0, 254, 2, 65, 255,
    24, 28, 7, 0, 15, 74, 2, 124, 108, 166, 171, 3, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[test]
fn greeter_decoder_rejects_geometry_bombs_animation_and_partial_png() {
    let frame = Frame::parse(PNG).unwrap();
    assert_eq!((frame.width, frame.height), (2, 1));
    for i in 0..PNG.len() {
        assert!(Frame::parse(&PNG[..i]).is_none());
    }
    let mut copy = PNG.to_vec();
    copy[37..41].copy_from_slice(b"acTL");
    assert!(Frame::parse(&copy).is_none());
    for (w, h) in [
        (0u32, 42u32),
        (16_385, 2),
        (8192, 8192),
        (u32::MAX, u32::MAX),
    ] {
        copy = PNG.to_vec();
        copy[16..20].copy_from_slice(&w.to_be_bytes());
        copy[20..24].copy_from_slice(&h.to_be_bytes());
        assert!(Frame::parse(&copy).is_none());
    }
    let wide = Frame {
        format: "png",
        width: 8000,
        height: 4000,
    };
    for (w, h) in [(4000, 8000), (8000, 4000)] {
        let size = wide.fitted(w, h).unwrap();
        assert!(size.width().max(size.height()) <= 4096);
        assert!(size.width() * size.height() <= 4 * 1024 * 1024);
    }
    assert!(wide.fitted(7, 3).is_none());
}

#[test]
fn greeter_decoder_jpeg_and_webp_headers_are_bounded() {
    let jpg = b"\xff\xd8\xff\xe1\0\x04hi\xff\xc2\0\x08\x08\0\x02\0\x03\x01\xff\xd9";
    let jpeg = Frame::parse(jpg).unwrap();
    assert_eq!((jpeg.width, jpeg.height), (3, 2));
    for i in 0..jpg.len() {
        assert!(Frame::parse(&jpg[..i]).is_none());
    }
    let lossless = b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2f\x02\x40\0\0\0";
    let webp = Frame::parse(lossless).unwrap();
    assert_eq!((webp.width, webp.height), (3, 2));
    for i in 0..lossless.len() {
        assert!(Frame::parse(&lossless[..i]).is_none());
    }
    let animation = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0";
    assert!(Frame::parse(animation).is_none());
    let lossy = b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\0\0\0\x9d\x01\x2a\x02\0\x03\0";
    let webp = Frame::parse(lossy).unwrap();
    assert_eq!((webp.width, webp.height), (2, 3));
}

#[tokio::test]
#[ignore = "requires a private build of Studio and unprivileged namespaces"]
async fn private_greeter_decoder_round_trip_checks_exact_visible_pixels() {
    let root = std::env::var_os("NIRIDESK_PRIVATE_GREETER_TEST_BINARY").unwrap();
    let binary = Path::new(&root);
    assert!(binary.is_absolute() && binary.file_name().unwrap() == "niridesk-studio");
    let image = run(sandbox(binary).unwrap(), PNG).await.unwrap();
    assert_eq!(image.rgb(), [254, 2, 65, 0, 0, 0]);
    assert!(!image.bytes().windows(7).any(|bytes| bytes == b"private"));
    assert!(run(sandbox(binary).unwrap(), &PNG[..30]).await.is_err());
}
