//! Unit tests for `screencopy`: SHM format conversion, padded stride, `y_invert`, Cairo ARGB32
//! round-trip and clamping, all 8 output transforms, wire/slug parsing, region intersection,
//! fractional DPI cropping, dimension/overflow guards, and sealed `memfd` SHM allocation.

use std::io::ErrorKind;
use std::os::fd::AsRawFd;

use wayland_client::WEnum;
use wayland_client::protocol::{wl_output, wl_shm};

use super::pixel_ops::{
    apply_output_transform_rgba, cairo_argb32_to_rgba, convert_shm_to_bgra, convert_shm_to_rgba,
    crop_rgba, logical_rect_to_physical_crop, rgba_to_bgra, rgba_to_cairo_argb32,
    validate_shm_buffer_dims,
};
use super::shm_and_dispatch::ShmBufferMem;
use super::types::{
    CaptureRegion, CapturedFrame, MAX_SCREENCOPY_BYTES, OutputInfo, OutputTransform,
    ScreencopyError, ShmPixelFormat,
};

#[test]
fn converts_all_four_shm_formats_with_padded_stride_and_y_invert() {
    // 2x2 image with stride = 12 bytes (4 bytes trailing sentinel padding per row).
    let width = 2_u32;
    let height = 2_u32;
    let stride = 12_u32;

    // XRGB8888: [B, G, R, X] -> RGBA [R, G, B, 255]
    let raw_xrgb = [
        10, 20, 30, 0, 40, 50, 60, 0, 99, 99, 99, 99, // row 0
        70, 80, 90, 0, 100, 110, 120, 0, 88, 88, 88, 88, // row 1
    ];
    let rgba =
        convert_shm_to_rgba(&raw_xrgb, width, height, stride, ShmPixelFormat::Xrgb8888, false)
            .unwrap();
    assert_eq!(
        rgba,
        vec![
            30, 20, 10, 255, 60, 50, 40, 255, // row 0
            90, 80, 70, 255, 120, 110, 100, 255, // row 1
        ]
    );

    let rgba_inv =
        convert_shm_to_rgba(&raw_xrgb, width, height, stride, ShmPixelFormat::Xrgb8888, true)
            .unwrap();
    assert_eq!(
        rgba_inv,
        vec![
            90, 80, 70, 255, 120, 110, 100, 255, // row 1 -> top
            30, 20, 10, 255, 60, 50, 40, 255, // row 0 -> bottom
        ]
    );

    // ARGB8888 preserves alpha channel.
    let raw_argb = [
        10, 20, 30, 128, 40, 50, 60, 200, 0xAA, 0xBB, 0xCC, 0xDD, // row 0
        70, 80, 90, 64, 100, 110, 120, 255, 0xEE, 0xFF, 0x11, 0x22, // row 1
    ];
    let rgba_argb =
        convert_shm_to_rgba(&raw_argb, width, height, stride, ShmPixelFormat::Argb8888, false)
            .unwrap();
    assert_eq!(&rgba_argb[0..4], &[30, 20, 10, 128]);
    assert_eq!(&rgba_argb[8..12], &[90, 80, 70, 64]);

    // XBGR8888: [R, G, B, X] -> RGBA [R, G, B, 255]
    let raw_xbgr = [
        11, 22, 33, 5, 44, 55, 66, 7, 0xFE, 0xED, 0xFA, 0xCE, // row 0
        77, 88, 99, 9, 111, 122, 133, 1, 0xCA, 0xFE, 0xBA, 0xBE, // row 1
    ];
    let rgba_xbgr =
        convert_shm_to_rgba(&raw_xbgr, width, height, stride, ShmPixelFormat::Xbgr8888, false)
            .unwrap();
    assert_eq!(&rgba_xbgr[0..4], &[11, 22, 33, 255]);
    assert_eq!(&rgba_xbgr[12..16], &[111, 122, 133, 255]);

    // ABGR8888: [R, G, B, A] -> identical RGBA + BGRA swizzle check
    let raw_abgr = [
        11, 22, 33, 44, 55, 66, 77, 88, 0xDE, 0xAD, 0xBE, 0xEF, // row 0
        99, 110, 121, 132, 143, 154, 165, 176, 0x12, 0x34, 0x56, 0x78, // row 1
    ];
    let rgba_abgr =
        convert_shm_to_rgba(&raw_abgr, width, height, stride, ShmPixelFormat::Abgr8888, true)
            .unwrap();
    assert_eq!(&rgba_abgr[0..4], &[99, 110, 121, 132]);
    assert_eq!(&rgba_abgr[8..12], &[11, 22, 33, 44]);

    // Direct BGRA conversion matches `rgba_to_bgra(convert_shm_to_rgba(...))` for all 4 formats x y_invert.
    let cases = [
        (ShmPixelFormat::Xrgb8888, &raw_xrgb[..]),
        (ShmPixelFormat::Argb8888, &raw_argb[..]),
        (ShmPixelFormat::Xbgr8888, &raw_xbgr[..]),
        (ShmPixelFormat::Abgr8888, &raw_abgr[..]),
    ];
    for (fmt, raw) in cases {
        for y_inv in [false, true] {
            let as_rgba = convert_shm_to_rgba(raw, width, height, stride, fmt, y_inv).unwrap();
            let as_bgra = convert_shm_to_bgra(raw, width, height, stride, fmt, y_inv).unwrap();
            assert_eq!(as_bgra, rgba_to_bgra(&as_rgba), "mismatch for {fmt:?} y_inv={y_inv}");
        }
    }
}

#[test]
fn convert_shm_rejects_short_buffer_and_accepts_trailing_slack() {
    let short = [0_u8; 15];
    assert!(matches!(
        convert_shm_to_rgba(&short, 2, 2, 8, ShmPixelFormat::Xrgb8888, false),
        Err(ScreencopyError::InvalidGeometry(_))
    ));
    assert!(matches!(
        convert_shm_to_bgra(&short, 2, 2, 8, ShmPixelFormat::Argb8888, true),
        Err(ScreencopyError::InvalidGeometry(_))
    ));

    let mut with_slack = vec![0x42_u8; 16 + 7];
    with_slack[0..4].copy_from_slice(&[1, 2, 3, 255]);
    let rgba =
        convert_shm_to_rgba(&with_slack, 2, 2, 8, ShmPixelFormat::Abgr8888, false).unwrap();
    assert_eq!(rgba.len(), 16);
    assert_eq!(&rgba[0..4], &[1, 2, 3, 255]);
    let bgra =
        convert_shm_to_bgra(&with_slack, 2, 2, 8, ShmPixelFormat::Abgr8888, false).unwrap();
    assert_eq!(bgra.len(), 16);
    assert_eq!(&bgra[0..4], &[3, 2, 1, 255]);
}

#[test]
fn cairo_argb32_round_trip_zero_alpha_clamp_and_trailing_bytes() {
    let rgba = vec![
        255, 0, 0, 255, // (0,0) red
        0, 255, 0, 255, // (1,0) green
        0, 0, 255, 255, // (2,0) blue
        200, 100, 50, 128, // (0,1) semi-transparent
        255, 255, 255, 0, // (1,1) fully transparent with non-zero RGB
        0, 0, 0, 255, // (2,1) black
    ];
    let cairo_buf = rgba_to_cairo_argb32(&rgba);
    let back = cairo_argb32_to_rgba(&cairo_buf);
    // Opaque pixels round-trip bit-exact; semi-transparent stays within +-1 rounding tolerance.
    assert_eq!(&back[0..12], &rgba[0..12]);
    assert!((i16::from(back[12]) - 200).abs() <= 1);
    assert_eq!(back[15], 128);
    // Zero alpha zeroes out RGB in both premultiply and un-premultiply directions.
    assert_eq!(&cairo_buf[16..20], &[0, 0, 0, 0]);
    assert_eq!(&back[16..20], &[0, 0, 0, 0]);

    // Malformed premultiplied Cairo pixel where channel > alpha clamps cleanly to 255.
    let overbright = ((10_u32 << 24) | (255 << 16) | (200 << 8) | 50).to_ne_bytes();
    assert_eq!(cairo_argb32_to_rgba(&overbright), vec![255, 255, 255, 10]);

    // Non-multiple-of-4 trailing bytes are ignored without panicking (zero-filled tail).
    let ragged = [10_u8, 20, 30, 40, 0xFF, 0xEE, 0xDD];
    assert_eq!(rgba_to_bgra(&ragged), vec![30, 20, 10, 40, 0, 0, 0]);
    assert_eq!(rgba_to_cairo_argb32(&ragged).len(), 7);
    assert_eq!(cairo_argb32_to_rgba(&ragged).len(), 7);
}

#[test]
fn all_eight_output_transforms_map_asymmetric_3x2_and_satisfy_group_laws() {
    // Distinct pixel indices 1..=6 packed in R channel so every position is uniquely identifiable.
    let px = |id: u8| [id, 0, 0, 255];
    let mut src = Vec::new();
    for id in 1..=6_u8 {
        src.extend_from_slice(&px(id));
    }
    let ids = |buf: &[u8]| -> Vec<u8> { buf.as_chunks::<4>().0.iter().map(|c| c[0]).collect() };

    let expected: [(OutputTransform, u32, u32, Vec<u8>); 8] = [
        (OutputTransform::Normal, 3, 2, vec![1, 2, 3, 4, 5, 6]),
        (OutputTransform::Rotated90, 2, 3, vec![4, 1, 5, 2, 6, 3]),
        (OutputTransform::Rotated180, 3, 2, vec![6, 5, 4, 3, 2, 1]),
        (OutputTransform::Rotated270, 2, 3, vec![3, 6, 2, 5, 1, 4]),
        (OutputTransform::Flipped, 3, 2, vec![3, 2, 1, 6, 5, 4]),
        (OutputTransform::Flipped90, 2, 3, vec![6, 3, 5, 2, 4, 1]),
        (OutputTransform::Flipped180, 3, 2, vec![4, 5, 6, 1, 2, 3]),
        (OutputTransform::Flipped270, 2, 3, vec![1, 4, 2, 5, 3, 6]),
    ];

    for (tf, ew, eh, exp_ids) in expected {
        let (out, ow, oh) = apply_output_transform_rgba(&src, 3, 2, tf).unwrap();
        assert_eq!((ow, oh), (ew, eh), "dims mismatch for {tf:?}");
        assert_eq!(tf.swaps_dimensions(), ew == 2 && eh == 3, "swaps_dimensions mismatch for {tf:?}");
        assert_eq!(ids(&out), exp_ids, "pixel order mismatch for {tf:?}");
    }

    // Rotated90 applied 4 times is identity; Flipped applied twice is identity.
    let mut cur = src.clone();
    let (mut cw, mut ch) = (3, 2);
    for _ in 0..4 {
        let (next, nw, nh) =
            apply_output_transform_rgba(&cur, cw, ch, OutputTransform::Rotated90).unwrap();
        cur = next;
        cw = nw;
        ch = nh;
    }
    assert_eq!((cw, ch, cur), (3, 2, src.clone()));

    for involution in [
        OutputTransform::Rotated180,
        OutputTransform::Flipped,
        OutputTransform::Flipped180,
        OutputTransform::Flipped270,
    ] {
        let (once, ow, oh) = apply_output_transform_rgba(&src, 3, 2, involution).unwrap();
        let (twice, tw, th) = apply_output_transform_rgba(&once, ow, oh, involution).unwrap();
        assert_eq!((tw, th, twice), (3, 2, src.clone()), "involution failed for {involution:?}");
    }

    // Invalid dims/lengths are rejected; Normal truncates excess bytes cleanly.
    assert!(apply_output_transform_rgba(&src, 0, 2, OutputTransform::Normal).is_err());
    assert!(apply_output_transform_rgba(&src, 3, 0, OutputTransform::Rotated90).is_err());
    assert!(apply_output_transform_rgba(&src[..23], 3, 2, OutputTransform::Normal).is_err());
    let mut padded = src.clone();
    padded.extend_from_slice(&[99, 99, 99, 99]);
    let (trimmed, _, _) = apply_output_transform_rgba(&padded, 3, 2, OutputTransform::Normal).unwrap();
    assert_eq!(trimmed, src);
}

#[test]
fn shm_pixel_format_and_output_transform_wire_and_slug_conversions() {
    for (wl, expected) in [
        (wl_shm::Format::Xrgb8888, ShmPixelFormat::Xrgb8888),
        (wl_shm::Format::Argb8888, ShmPixelFormat::Argb8888),
        (wl_shm::Format::Xbgr8888, ShmPixelFormat::Xbgr8888),
        (wl_shm::Format::Abgr8888, ShmPixelFormat::Abgr8888),
    ] {
        assert_eq!(ShmPixelFormat::from_wl_shm(WEnum::Value(wl)), Some(expected));
        assert_eq!(expected.to_wl_shm(), wl);
    }
    assert_eq!(
        ShmPixelFormat::from_wl_shm(WEnum::Unknown(ShmPixelFormat::DRM_FORMAT_XBGR8888)),
        Some(ShmPixelFormat::Xbgr8888)
    );
    assert_eq!(
        ShmPixelFormat::from_wl_shm(WEnum::Unknown(ShmPixelFormat::DRM_FORMAT_ABGR8888)),
        Some(ShmPixelFormat::Abgr8888)
    );
    assert_eq!(ShmPixelFormat::from_wl_shm(WEnum::Unknown(0xDEAD_BEEF)), None);
    assert!(
        ShmPixelFormat::Xrgb8888.preference_rank() > ShmPixelFormat::Argb8888.preference_rank()
            && ShmPixelFormat::Argb8888.preference_rank() > ShmPixelFormat::Xbgr8888.preference_rank()
            && ShmPixelFormat::Xbgr8888.preference_rank() > ShmPixelFormat::Abgr8888.preference_rank()
    );

    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::Normal)),
        OutputTransform::Normal
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::_90)),
        OutputTransform::Rotated90
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::_180)),
        OutputTransform::Rotated180
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::_270)),
        OutputTransform::Rotated270
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::Flipped)),
        OutputTransform::Flipped
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::Flipped90)),
        OutputTransform::Flipped90
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::Flipped180)),
        OutputTransform::Flipped180
    );
    assert_eq!(
        OutputTransform::from_wl_transform(WEnum::Value(wl_output::Transform::Flipped270)),
        OutputTransform::Flipped270
    );
    assert_eq!(OutputTransform::from_wl_transform(WEnum::Unknown(99)), OutputTransform::Normal);

    for (slug, exp) in [
        (" 90 ", OutputTransform::Rotated90),
        ("ROTATED_90", OutputTransform::Rotated90),
        ("rotated180", OutputTransform::Rotated180),
        ("270", OutputTransform::Rotated270),
        ("Flipped", OutputTransform::Flipped),
        ("FLIPPED_90", OutputTransform::Flipped90),
        ("flipped180", OutputTransform::Flipped180),
        ("rotated_270", OutputTransform::Rotated270),
        ("flipped_270", OutputTransform::Flipped270),
        ("bogus", OutputTransform::Normal),
    ] {
        assert_eq!(OutputTransform::from_slug(slug), exp, "slug={slug:?}");
    }
}

#[test]
fn capture_region_bounds_intersection_and_output_info_logical_region() {
    let r = CaptureRegion::new(i32::MAX, -100, u32::MAX, 250);
    assert_eq!(r.right(), i32::MAX as i64 + u32::MAX as i64);
    assert_eq!(r.bottom(), 150);

    // Full-span u32::MAX intersection at i32::MIN preserves exact bounds without overflow.
    let huge_a = CaptureRegion::new(i32::MIN, 0, u32::MAX, 10);
    let huge_b = CaptureRegion::new(i32::MIN, 0, u32::MAX, 10);
    assert_eq!(huge_a.intersect(huge_b), Some(huge_a));

    // Partial, touching-edge, disjoint, and zero-size intersections.
    let base = CaptureRegion::new(-100, -50, 200, 100);
    assert_eq!(
        base.intersect(CaptureRegion::new(0, 0, 200, 100)),
        Some(CaptureRegion::new(0, 0, 100, 50))
    );
    assert_eq!(base.intersect(CaptureRegion::new(100, -50, 50, 100)), None);
    assert_eq!(base.intersect(CaptureRegion::new(200, 200, 10, 10)), None);
    assert_eq!(base.intersect(CaptureRegion::new(0, 0, 0, 50)), None);

    let out = OutputInfo {
        global_name: 1,
        name: "DP-1".into(),
        description: "Test Monitor".into(),
        logical_x: 1920,
        logical_y: 0,
        logical_width: 3072,
        logical_height: 1728,
        physical_width: 3840,
        physical_height: 2160,
        scale: 1.25,
        integer_scale: 2,
        transform: OutputTransform::Normal,
    };
    assert_eq!(out.logical_region(), CaptureRegion::new(1920, 0, 3072, 1728));
}

#[test]
fn crop_rgba_and_captured_frame_crop_helpers_validate_all_boundaries() {
    let mut rgba = Vec::new();
    for y in 0..4_u8 {
        for x in 0..4_u8 {
            rgba.extend_from_slice(&[x * 10, y * 10, 100, 255]);
        }
    }
    assert_eq!(
        crop_rgba(&rgba, 4, 4, 1, 2, 2, 1).unwrap(),
        vec![10, 20, 100, 255, 20, 20, 100, 255]
    );
    assert!(crop_rgba(&rgba, 4, 4, 0, 0, 0, 1).is_err());
    assert!(crop_rgba(&rgba, 4, 4, 0, 0, 1, 0).is_err());
    assert!(crop_rgba(&rgba, 4, 4, u32::MAX, 0, 1, 1).is_err());
    assert!(crop_rgba(&rgba, 4, 4, 0, u32::MAX, 1, 1).is_err());
    assert!(crop_rgba(&rgba, 4, 4, 3, 0, 2, 1).is_err());
    assert!(crop_rgba(&rgba[..63], 4, 4, 0, 0, 1, 1).is_err());

    let frame = CapturedFrame {
        width: 4,
        height: 4,
        rgba: rgba.clone(),
        logical_x: 0,
        logical_y: 0,
        logical_width: 4,
        logical_height: 4,
        scale: 1.0,
        output_name: Some("HDMI-A-1".into()),
        source_format: ShmPixelFormat::Argb8888,
        y_inverted: true,
        transform: OutputTransform::Rotated90,
    };
    assert_eq!(frame.to_bgra(), rgba_to_bgra(&rgba));
    assert_eq!(frame.to_cairo_argb32(), rgba_to_cairo_argb32(&rgba));

    // Non-positive/non-finite scales fall back to 1.0; metadata resets to top-down Normal.
    for bad_scale in [0.0, -2.0, f64::NAN, f64::NEG_INFINITY] {
        let f = CapturedFrame { scale: bad_scale, ..frame.clone() };
        let c = f.crop_physical(1, 1, 2, 2).unwrap();
        assert_eq!(c.scale, 1.0);
        assert_eq!((c.logical_x, c.logical_y, c.logical_width, c.logical_height), (1, 1, 2, 2));
        assert!(!c.y_inverted);
        assert_eq!(c.transform, OutputTransform::Normal);
    }

    // crop_logical clips partial overlaps and rejects disjoint regions.
    let partial = frame.crop_logical(CaptureRegion::new(2, 2, 10, 10)).unwrap();
    assert_eq!((partial.width, partial.height), (2, 2));
    assert_eq!((partial.logical_x, partial.logical_y), (2, 2));
    assert_eq!((partial.logical_width, partial.logical_height), (2, 2));
    assert!(!partial.y_inverted);
    assert_eq!(partial.transform, OutputTransform::Normal);
    assert!(matches!(
        frame.crop_logical(CaptureRegion::new(100, 100, 10, 10)),
        Err(ScreencopyError::InvalidGeometry(_))
    ));
}

#[test]
fn fractional_125x_logical_crop_maps_cleanly_to_4k_physical_pixels() {
    let output_logical = CaptureRegion::new(0, 0, 3072, 1728);
    let sel = CaptureRegion::new(100, 200, 800, 600);
    let (px, py, pw, ph) =
        logical_rect_to_physical_crop(sel, output_logical, 3840, 2160).unwrap();
    assert_eq!((px, py, pw, ph), (125, 250, 1000, 750));

    let full =
        logical_rect_to_physical_crop(output_logical, output_logical, 3840, 2160).unwrap();
    assert_eq!(full, (0, 0, 3840, 2160));
}

#[test]
fn memfd_shm_buffer_allocation_seals_and_invalid_lengths() {
    let zero_err = ShmBufferMem::allocate(c"test-shm-zero", 0).err().unwrap();
    assert_eq!(zero_err.kind(), ErrorKind::InvalidInput);
    let huge_err = ShmBufferMem::allocate(c"test-shm-huge", MAX_SCREENCOPY_BYTES + 1)
        .err()
        .unwrap();
    assert_eq!(huge_err.kind(), ErrorKind::InvalidInput);

    let shm = ShmBufferMem::allocate(c"test-screencopy-shm", 4096).unwrap();
    assert_eq!(shm.as_slice().len(), 4096);
    assert!(shm.as_slice().iter().all(|&b| b == 0));

    // SAFETY: `shm.as_fd()` is a live memfd owned by `shm`; `F_GET_SEALS` only reads seal flags.
    let seals = unsafe { libc::fcntl(shm.as_fd().as_raw_fd(), libc::F_GET_SEALS) };
    assert!(seals >= 0);
    let required = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    assert_eq!(seals & required, required);
    assert_eq!(seals & libc::F_SEAL_WRITE, 0);
}

#[test]
fn validate_shm_buffer_dims_rejects_malformed_and_oversized_offers() {
    assert!(validate_shm_buffer_dims(0, 10, 40).is_err());
    assert!(validate_shm_buffer_dims(10, 0, 40).is_err());
    assert!(validate_shm_buffer_dims(10, 10, 39).is_err());
    assert!(validate_shm_buffer_dims(u32::MAX, 1, 4).is_err());
    assert!(validate_shm_buffer_dims(1, u32::MAX, 4).is_err());
    assert!(validate_shm_buffer_dims((i32::MAX as u32) + 1, 1, 4).is_err());
    assert!(validate_shm_buffer_dims(1, (i32::MAX as u32) + 1, 4).is_err());
    assert!(validate_shm_buffer_dims(1, 1, (i32::MAX as u32) + 1).is_err());
    assert!(validate_shm_buffer_dims(10_000, 10_000, 40_000).is_err());
    // Exact MAX_SCREENCOPY_BYTES boundary passes; one extra row fails.
    let max_rows = (MAX_SCREENCOPY_BYTES / 4096) as u32;
    assert_eq!(
        validate_shm_buffer_dims(1024, max_rows, 4096).unwrap(),
        (1024, max_rows as usize, 4096, MAX_SCREENCOPY_BYTES)
    );
    assert!(validate_shm_buffer_dims(1024, max_rows + 1, 4096).is_err());
    assert_eq!(validate_shm_buffer_dims(2, 3, 12).unwrap(), (2, 3, 12, 36));
}

#[test]
fn crop_guards_non_finite_scale_and_extreme_negative_origin() {
    let frame = CapturedFrame {
        width: 4,
        height: 4,
        rgba: vec![255; 4 * 4 * 4],
        logical_x: 10,
        logical_y: 20,
        logical_width: 4,
        logical_height: 4,
        scale: f64::INFINITY,
        output_name: None,
        source_format: ShmPixelFormat::Xrgb8888,
        y_inverted: false,
        transform: OutputTransform::Normal,
    };
    let cropped = frame.crop_physical(1, 1, 2, 2).unwrap();
    assert_eq!(cropped.scale, 1.0);
    assert_eq!((cropped.logical_x, cropped.logical_y), (11, 21));
    assert_eq!((cropped.logical_width, cropped.logical_height), (2, 2));

    let tiny_scale_frame = CapturedFrame {
        logical_x: i32::MAX - 5,
        scale: 1e-300,
        ..frame
    };
    let sat = tiny_scale_frame.crop_physical(2, 0, 2, 2).unwrap();
    assert_eq!(sat.logical_x, i32::MAX);
    assert_eq!(sat.logical_width, u32::MAX);

    let wide = CaptureRegion::new(-1_500_000_000, 0, 3_000_000_000, 1000);
    let sel = CaptureRegion::new(1_000_000_000, 0, 100, 100);
    assert_eq!(
        logical_rect_to_physical_crop(sel, wide, 3000, 1000),
        Some((2500, 0, 1, 100))
    );
}

#[test]
fn logical_rect_to_physical_crop_handles_zero_and_edge_dimensions() {
    let valid = CaptureRegion::new(0, 0, 100, 100);
    let zero_w = CaptureRegion::new(0, 0, 0, 100);
    let zero_h = CaptureRegion::new(0, 0, 100, 0);
    assert_eq!(logical_rect_to_physical_crop(valid, valid, 0, 100), None);
    assert_eq!(logical_rect_to_physical_crop(valid, valid, 100, 0), None);
    assert_eq!(logical_rect_to_physical_crop(valid, zero_w, 100, 100), None);
    assert_eq!(logical_rect_to_physical_crop(valid, zero_h, 100, 100), None);
    assert_eq!(
        logical_rect_to_physical_crop(CaptureRegion::new(200, 200, 10, 10), valid, 100, 100),
        None
    );

    let one_px = CaptureRegion::new(0, 0, 1, 1);
    assert_eq!(
        logical_rect_to_physical_crop(one_px, one_px, 1, 1),
        Some((0, 0, 1, 1))
    );

    let logical_1000 = CaptureRegion::new(0, 0, 1000, 1000);
    let corner_px = CaptureRegion::new(999, 999, 1, 1);
    assert_eq!(
        logical_rect_to_physical_crop(corner_px, logical_1000, 10, 10),
        Some((9, 9, 1, 1))
    );

    let huge_logical = CaptureRegion::new(0, 0, 1000, 10);
    let right_edge = CaptureRegion::new(999, 0, 1, 10);
    let (hx, hy, hw, hh) =
        logical_rect_to_physical_crop(right_edge, huge_logical, u32::MAX, 10).unwrap();
    assert!(hx < u32::MAX && hw >= 1 && hx.checked_add(hw).is_some());
    assert_eq!((hy, hh), (0, 10));
}
