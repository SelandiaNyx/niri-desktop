//! Unit tests for `wayland_bridge` pure geometry helpers and predicates:
//!
//! - **What this module owns**: Display-free verification of GSK renderer type-name matching
//!   (`is_gl_renderer_type_name`), blur region rectangle clamping (`compute_blur_region_rect`),
//!   empty click-through `cairo::Region` invariants (`create_empty_input_region`), Cairo rectangle
//!   bounds/degenerate behavior, and `ext_background_effect_manager_v1` capability bitflags.
//! - **Explicitly does NOT own**: Live Wayland compositor or EGL runtime tests (covered by
//!   `niridesk-ctl monkey` and headless `--self-test` gates).
//! - **Safety & degradation invariants**: Runs without a display server, D-Bus session, or
//!   privileged resources.

use niridesk_wayland::BlurRegionRect;
use niridesk_wayland::idle_and_effects::capabilities_support_blur;
use niridesk_wayland::official::ext_background_effect_v1::ext_background_effect_manager_v1::Capability as BgCapability;
use niridesk_wayland::wayland_client::WEnum;

use super::{
    compute_blur_region_rect, create_empty_input_region, is_gl_renderer_type_name,
    tune_socket_send_buffer_fd,
};

#[test]
fn gl_renderer_predicate_matches_only_gl_backends() {
    assert!(is_gl_renderer_type_name("GskGLRenderer"));
    assert!(is_gl_renderer_type_name("GskNglRenderer"));
    assert!(is_gl_renderer_type_name("GskOldGLRenderer"));
    assert!(!is_gl_renderer_type_name("GskVulkanRenderer"));
    assert!(!is_gl_renderer_type_name("GskCairoRenderer"));
    assert!(!is_gl_renderer_type_name(""));
}

#[test]
fn gl_renderer_predicate_rejects_case_mismatches_and_partial_names() {
    for candidate in [
        "gskglrenderer",
        "gsknglrenderer",
        "gskoldglrenderer",
        " GskGLRenderer",
        "MyGskGLRenderer",
        "Gsk",
        "GskG",
        "GskOld",
        "VulkanGLRenderer",
        "CairoRenderer",
    ] {
        assert!(
            !is_gl_renderer_type_name(candidate),
            "unexpected GL match for {candidate:?}"
        );
    }
    assert!(is_gl_renderer_type_name("GskGL"));
    assert!(is_gl_renderer_type_name("GskNgl"));
    assert!(is_gl_renderer_type_name("GskOldGL"));
}

#[test]
fn blur_region_rect_prefers_largest_axis_and_clamps_degenerate_dims() {
    assert_eq!(
        compute_blur_region_rect(1920, 1080, 1280, 720),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    );
    assert_eq!(
        compute_blur_region_rect(400, 900, 1024, 300),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1024,
            height: 900,
        }
    );
    assert_eq!(
        compute_blur_region_rect(0, 0, 0, 0),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
    assert_eq!(
        compute_blur_region_rect(-50, 120, 80, -10),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 80,
            height: 120,
        }
    );
    assert_eq!(
        compute_blur_region_rect(-1, -1, -200, -300),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
    assert_eq!(
        compute_blur_region_rect(i32::MIN, i32::MIN, i32::MIN, i32::MIN),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
}

#[test]
fn blur_region_rect_handles_oversized_i32_max_without_overflow() {
    assert_eq!(
        compute_blur_region_rect(i32::MAX, 1, 1, i32::MAX),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: i32::MAX,
            height: i32::MAX,
        }
    );
    assert_eq!(
        compute_blur_region_rect(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: i32::MAX,
            height: i32::MAX,
        }
    );
    assert_eq!(
        compute_blur_region_rect(i32::MIN, i32::MAX, i32::MAX, i32::MIN),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: i32::MAX,
            height: i32::MAX,
        }
    );
    assert_eq!(
        compute_blur_region_rect(i32::MAX, 0, -1, i32::MAX),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: i32::MAX,
            height: i32::MAX,
        }
    );
}

#[test]
fn empty_input_region_is_empty_and_rejects_points_and_rects_across_bounds() {
    let empty = create_empty_input_region();
    assert!(empty.status().is_ok());
    assert!(empty.is_empty());
    assert_eq!(empty.num_rectangles(), 0);

    for (x, y) in [
        (0, 0),
        (1, 1),
        (-1, -1),
        (1920, 1080),
        (i32::MIN, i32::MIN),
        (i32::MAX, i32::MAX),
    ] {
        assert!(
            !empty.contains_point(x, y),
            "empty input region must not contain ({x}, {y})"
        );
    }

    for rect in [
        cairo::RectangleInt::new(0, 0, 0, 0),
        cairo::RectangleInt::new(0, 0, 1, 1),
        cairo::RectangleInt::new(-10, -10, 20, 20),
        cairo::RectangleInt::new(0, 0, -5, -5),
        cairo::RectangleInt::new(0, 0, 100_000, 100_000),
    ] {
        assert_eq!(empty.contains_rectangle(&rect), cairo::RegionOverlap::Out);
    }

    let cloned = empty.copy();
    assert!(cloned.is_empty());
    assert_eq!(cloned.num_rectangles(), 0);
    assert_eq!(empty, cloned);
}

#[test]
fn cairo_region_from_blur_rect_handles_bounds_and_degenerate_extents() {
    let normal = compute_blur_region_rect(1920, 1080, 0, 0);
    let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
        normal.x,
        normal.y,
        normal.width,
        normal.height,
    ));
    assert_eq!(region.num_rectangles(), 1);
    assert!(region.contains_point(0, 0));
    assert!(region.contains_point(1919, 1079));
    assert!(!region.contains_point(1920, 0));
    assert!(!region.contains_point(0, 1080));
    assert!(!region.contains_point(-1, 0));
    assert_eq!(
        region.rectangle(0),
        cairo::RectangleInt::new(0, 0, 1920, 1080)
    );

    let clamped = compute_blur_region_rect(0, 0, -5, -5);
    let clamped_region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
        clamped.x,
        clamped.y,
        clamped.width,
        clamped.height,
    ));
    assert_eq!(clamped_region.num_rectangles(), 1);
    assert!(clamped_region.contains_point(0, 0));
    assert!(!clamped_region.contains_point(1, 0));
    assert!(!clamped_region.contains_point(0, 1));

    let oversized = compute_blur_region_rect(100_000, 100_000, 1, 1);
    let oversized_region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
        oversized.x,
        oversized.y,
        oversized.width,
        oversized.height,
    ));
    assert_eq!(oversized_region.num_rectangles(), 1);
    assert_eq!(
        oversized_region.rectangle(0),
        cairo::RectangleInt::new(0, 0, 100_000, 100_000)
    );

    let zero_raw = cairo::Region::create_rectangle(&cairo::RectangleInt::new(0, 0, 0, 0));
    assert!(zero_raw.is_empty());
    assert_eq!(zero_raw.num_rectangles(), 0);

    let neg_raw = cairo::Region::create_rectangle(&cairo::RectangleInt::new(10, 10, -5, -5));
    assert!(neg_raw.is_empty());
    assert_eq!(neg_raw.num_rectangles(), 0);
}

#[test]
fn blur_capabilities_bitflag_decoding_handles_known_and_unknown_values() {
    assert!(capabilities_support_blur(WEnum::Value(BgCapability::Blur)));
    assert!(!capabilities_support_blur(WEnum::Value(
        BgCapability::empty()
    )));
    assert!(!capabilities_support_blur(WEnum::Unknown(0)));
    assert!(capabilities_support_blur(WEnum::Unknown(1)));
    assert!(!capabilities_support_blur(WEnum::Unknown(2)));
    assert!(capabilities_support_blur(WEnum::Unknown(3)));
    assert!(capabilities_support_blur(WEnum::Unknown(u32::MAX)));
}

#[test]
fn socket_send_buffer_tuner_raises_without_shrinking_and_rejects_invalid_args() {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    assert_eq!(tune_socket_send_buffer_fd(-1, 2 * 1024 * 1024), None);
    let (sock, _peer) = UnixStream::pair().expect("create unix socket pair");
    let fd = sock.as_raw_fd();
    assert_eq!(tune_socket_send_buffer_fd(fd, 0), None);
    assert_eq!(tune_socket_send_buffer_fd(fd, -4096), None);

    let initial = tune_socket_send_buffer_fd(fd, 1).expect("read initial SO_SNDBUF");
    let raised = tune_socket_send_buffer_fd(fd, 2 * 1024 * 1024).expect("raise SO_SNDBUF");
    assert!(raised >= initial, "expected raised={raised} >= initial={initial}");
    let kept = tune_socket_send_buffer_fd(fd, 16 * 1024).expect("keep SO_SNDBUF");
    assert_eq!(kept, raised, "smaller target must never shrink SO_SNDBUF");
}
