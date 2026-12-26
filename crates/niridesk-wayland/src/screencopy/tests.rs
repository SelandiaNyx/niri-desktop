//! Unit tests for `screencopy`: SHM format conversion, padded stride, `y_invert`, Cairo ARGB32
//! round-trip, output transforms, fractional DPI cropping, and `memfd` SHM readback.

use super::pixel_ops::{
    apply_output_transform_rgba, cairo_argb32_to_rgba, convert_shm_to_bgra, convert_shm_to_rgba,
    logical_rect_to_physical_crop, rgba_to_cairo_argb32, validate_shm_buffer_dims,
};
use super::shm_and_dispatch::ShmBufferMem;
use super::types::{CaptureRegion, CapturedFrame, OutputTransform, ShmPixelFormat};

#[test]
fn converts_all_four_shm_formats_with_padded_stride_and_y_invert() {
    // 2x2 image with stride = 12 bytes (4 bytes trailing padding per row).
    // Row 0: pixel (0,0), pixel (1,0)
    // Row 1: pixel (0,1), pixel (1,1)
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
        10, 20, 30, 128, 40, 50, 60, 200, 0, 0, 0, 0, // row 0
        70, 80, 90, 64, 100, 110, 120, 255, 0, 0, 0, 0, // row 1
    ];
    let rgba_argb =
        convert_shm_to_rgba(&raw_argb, width, height, stride, ShmPixelFormat::Argb8888, false)
            .unwrap();
    assert_eq!(&rgba_argb[0..4], &[30, 20, 10, 128]);
    assert_eq!(&rgba_argb[8..12], &[90, 80, 70, 64]);

    // XBGR8888: [R, G, B, X] -> RGBA [R, G, B, 255]
    let raw_xbgr = [
        11, 22, 33, 5, 44, 55, 66, 7, 0, 0, 0, 0, // row 0
        77, 88, 99, 9, 111, 122, 133, 1, 0, 0, 0, 0, // row 1
    ];
    let rgba_xbgr =
        convert_shm_to_rgba(&raw_xbgr, width, height, stride, ShmPixelFormat::Xbgr8888, false)
            .unwrap();
    assert_eq!(&rgba_xbgr[0..4], &[11, 22, 33, 255]);
    assert_eq!(&rgba_xbgr[12..16], &[111, 122, 133, 255]);

    // ABGR8888: [R, G, B, A] -> identical RGBA + BGRA swizzle check
    let raw_abgr = [
        11, 22, 33, 44, 55, 66, 77, 88, 0, 0, 0, 0, // row 0
        99, 110, 121, 132, 143, 154, 165, 176, 0, 0, 0, 0, // row 1
    ];
    let rgba_abgr =
        convert_shm_to_rgba(&raw_abgr, width, height, stride, ShmPixelFormat::Abgr8888, true)
            .unwrap();
    assert_eq!(&rgba_abgr[0..4], &[99, 110, 121, 132]);
    assert_eq!(&rgba_abgr[8..12], &[11, 22, 33, 44]);

    let bgra_abgr =
        convert_shm_to_bgra(&raw_abgr, width, height, stride, ShmPixelFormat::Abgr8888, true)
            .unwrap();
    assert_eq!(&bgra_abgr[0..4], &[121, 110, 99, 132]);
}

#[test]
fn cairo_argb32_round_trip_and_output_transforms() {
    let rgba = vec![
        255, 0, 0, 255, // (0,0) red
        0, 255, 0, 255, // (1,0) green
        0, 0, 255, 255, // (2,0) blue
        200, 100, 50, 128, // (0,1) semi-transparent
        255, 255, 255, 255, // (1,1) white
        0, 0, 0, 255, // (2,1) black
    ];
    let cairo_buf = rgba_to_cairo_argb32(&rgba);
    let back = cairo_argb32_to_rgba(&cairo_buf);
    // Opaque pixels round-trip bit-exact; semi-transparent stays within +-1 rounding tolerance.
    assert_eq!(&back[0..12], &rgba[0..12]);
    assert!((i16::from(back[12]) - 200).abs() <= 1);
    assert_eq!(back[15], 128);

    // Rotated90 turns 3x2 into 2x3; Rotated90 applied 4 times is identity!
    let (r1, w1, h1) =
        apply_output_transform_rgba(&rgba, 3, 2, OutputTransform::Rotated90).unwrap();
    assert_eq!((w1, h1), (2, 3));
    let (r2, w2, h2) =
        apply_output_transform_rgba(&r1, w1, h1, OutputTransform::Rotated90).unwrap();
    assert_eq!((w2, h2), (3, 2));
    let (r3, w3, h3) =
        apply_output_transform_rgba(&r2, w2, h2, OutputTransform::Rotated90).unwrap();
    let (r4, w4, h4) =
        apply_output_transform_rgba(&r3, w3, h3, OutputTransform::Rotated90).unwrap();
    assert_eq!((w4, h4), (3, 2));
    assert_eq!(r4, rgba);
}

#[test]
fn fractional_125x_logical_crop_maps_cleanly_to_4k_physical_pixels() {
    let output_logical = CaptureRegion::new(0, 0, 3072, 1728);
    let sel = CaptureRegion::new(100, 200, 800, 600);
    let (px, py, pw, ph) =
        logical_rect_to_physical_crop(sel, output_logical, 3840, 2160).unwrap();
    assert_eq!((px, py, pw, ph), (125, 250, 1000, 750));

    // Full-output region maps to exact 3840x2160.
    let full =
        logical_rect_to_physical_crop(output_logical, output_logical, 3840, 2160).unwrap();
    assert_eq!(full, (0, 0, 3840, 2160));
}

#[test]
fn memfd_shm_buffer_allocation_and_readback() {
    let shm = ShmBufferMem::allocate(c"test-screencopy-shm", 4096).unwrap();
    assert_eq!(shm.as_slice().len(), 4096);
    assert!(shm.as_slice().iter().all(|&b| b == 0));
}

#[test]
fn validate_shm_buffer_dims_rejects_malformed_and_oversized_offers() {
    assert!(validate_shm_buffer_dims(0, 10, 40).is_err());
    assert!(validate_shm_buffer_dims(10, 0, 40).is_err());
    assert!(validate_shm_buffer_dims(10, 10, 39).is_err());
    assert!(validate_shm_buffer_dims(u32::MAX, 1, 4).is_err());
    assert!(validate_shm_buffer_dims(1, u32::MAX, 4).is_err());
    assert!(validate_shm_buffer_dims(10_000, 10_000, 40_000).is_err());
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

    // Minimum 1x1 physical frame keeps px0 + 1 <= frame_w.
    let one_px = CaptureRegion::new(0, 0, 1, 1);
    assert_eq!(
        logical_rect_to_physical_crop(one_px, one_px, 1, 1),
        Some((0, 0, 1, 1))
    );

    // Right/bottom edge sub-pixel that rounds up to frame_w/frame_h clamps cleanly to 1x1.
    let logical_1000 = CaptureRegion::new(0, 0, 1000, 1000);
    let corner_px = CaptureRegion::new(999, 999, 1, 1);
    assert_eq!(
        logical_rect_to_physical_crop(corner_px, logical_1000, 10, 10),
        Some((9, 9, 1, 1))
    );

    // Near-u32::MAX frame width at the right edge must not overflow px0 + 1.
    let huge_logical = CaptureRegion::new(0, 0, 1000, 10);
    let right_edge = CaptureRegion::new(999, 0, 1, 10);
    let (hx, hy, hw, hh) =
        logical_rect_to_physical_crop(right_edge, huge_logical, u32::MAX, 10).unwrap();
    assert!(hx < u32::MAX && hw >= 1 && hx.checked_add(hw).is_some());
    assert_eq!((hy, hh), (0, 10));
}
