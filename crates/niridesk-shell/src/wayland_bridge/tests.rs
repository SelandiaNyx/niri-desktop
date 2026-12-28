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

use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_wayland::BlurRegionRect;
use niridesk_wayland::idle_and_effects::capabilities_support_blur;
use niridesk_wayland::official::ext_background_effect_v1::ext_background_effect_manager_v1::Capability as BgCapability;
use niridesk_wayland::wayland_client::WEnum;

use super::{
    compute_blur_region_rect, create_empty_input_region, is_gl_renderer_type_name,
    tune_socket_send_buffer_fd,
};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    (0x00u8..=0x1Fu8)
        .map(char::from)
        .chain(std::iter::once('\x7F'))
        .chain((0x80u8..=0x9Fu8).map(char::from))
        .collect()
}

fn all_18_non_control_unicode_ws() -> Vec<char> {
    ('\0'..=char::MAX)
        .filter(|&c| c != ' ' && !c.is_control() && c.is_whitespace())
        .collect()
}

struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

    // Exercise our boundary, never pass a negative extent straight to
    // Pixman (which treats that as a caller bug).
    let negative = compute_blur_region_rect(i32::MIN, i32::MIN, -5, -5);
    let safe = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
        negative.x, negative.y, negative.width, negative.height,
    ));
    assert_eq!(safe.rectangle(0), cairo::RectangleInt::new(0, 0, 1, 1));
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

#[test]
fn gl_renderer_predicate_rejects_any_bidi_controls_and_whitespace() {
    let controls = all_65_c0_del_c1_controls();
    let unicode_ws = all_18_non_control_unicode_ws();
    assert_eq!(controls.len(), 65);
    assert_eq!(unicode_ws.len(), 18);

    for ch in CANONICAL_17_BIDI
        .into_iter()
        .chain(controls)
        .chain(unicode_ws)
        .chain(std::iter::once(' '))
    {
        for base in ["GskGLRenderer", "GskNglRenderer", "GskOldGLRenderer"] {
            for candidate in [
                format!("{ch}{base}"),
                format!("GskGL{ch}Renderer"),
                format!("{base}{ch}"),
            ] {
                assert!(
                    !is_gl_renderer_type_name(&candidate),
                    "U+{:04X} must be rejected in {candidate:?}",
                    ch as u32
                );
            }
        }
    }
}

#[test]
fn blur_region_rect_is_axis_symmetric_and_always_positive() {
    let values = [i32::MIN, -100, -1, 0, 1, 64, 1920, i32::MAX - 1, i32::MAX];
    for &sw in &values {
        for &ww in &values {
            let a = compute_blur_region_rect(sw, ww, ww, sw);
            let b = compute_blur_region_rect(ww, sw, sw, ww);
            assert_eq!(a, b);
            assert_eq!(a.x, 0);
            assert_eq!(a.y, 0);
            assert!(a.width >= 1);
            assert!(a.height >= 1);
        }
    }
    assert_eq!(
        compute_blur_region_rect(0, 1, 1, 0),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
    assert_eq!(
        compute_blur_region_rect(i32::MAX - 1, i32::MAX, i32::MAX, i32::MAX - 1),
        BlurRegionRect {
            x: 0,
            y: 0,
            width: i32::MAX,
            height: i32::MAX,
        }
    );
}

#[test]
fn empty_input_region_algebra_and_extents_stay_empty() {
    let empty = create_empty_input_region();
    let ext = cairo::RectangleInt::new(9, 9, 9, 9);
    empty.extents(&ext);
    assert_eq!(ext, cairo::RectangleInt::new(0, 0, 0, 0));

    let working = empty.copy();
    let full = cairo::Region::create_rectangle(&cairo::RectangleInt::new(0, 0, 1920, 1080));
    working.intersect(&full).expect("intersect empty region");
    assert!(working.is_empty());

    let patch = cairo::RectangleInt::new(10, 20, 100, 50);
    working.union_rectangle(&patch).expect("union patch");
    assert_eq!(working.num_rectangles(), 1);
    working.subtract_rectangle(&patch).expect("subtract patch");
    assert!(working.is_empty());
    assert!(empty.is_empty(), "original empty region must remain empty");
}

#[test]
fn blur_capabilities_single_bit_sweep_handles_all_32_bits() {
    for bit in 0..32u32 {
        let mask = 1u32 << bit;
        assert_eq!(
            capabilities_support_blur(WEnum::Unknown(mask)),
            bit == 0,
            "single bit {bit} mask={mask:#x}"
        );
        assert!(
            capabilities_support_blur(WEnum::Unknown(mask | 1)),
            "bit {bit} combined with blur bit must support blur"
        );
    }
}

#[test]
fn socket_send_buffer_tuner_rejects_non_socket_closed_fd_and_handles_max_target() {
    use std::fs::OpenOptions;
    use std::os::fd::{AsRawFd, IntoRawFd};
    use std::os::unix::net::UnixStream;

    for bad_fd in [i32::MIN, i32::MIN + 1, -4096, -1] {
        assert_eq!(tune_socket_send_buffer_fd(bad_fd, 4096), None);
    }

    // Regular file FD triggers ENOTSOCK and returns None.
    let dir = TempDirGuard::new("niridesk-wb-sndbuf-test");
    let file_path = dir.0.join("not-a-socket.bin");
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .read(true)
        .open(&file_path)
        .expect("create temp file");
    assert_eq!(tune_socket_send_buffer_fd(file.as_raw_fd(), 4096), None);
    drop(file);

    // Closed FD triggers EBADF and returns None.
    let (tmp_sock, _peer) = UnixStream::pair().expect("create temp unix socket pair");
    let raw_fd = tmp_sock.into_raw_fd();
    // SAFETY: `raw_fd` is owned exclusively here after `into_raw_fd()` and closed once.
    unsafe {
        libc::close(raw_fd);
    }
    assert_eq!(tune_socket_send_buffer_fd(raw_fd, 4096), None);

    // Extreme i32::MAX target never shrinks or panics.
    let (sock, _peer2) = UnixStream::pair().expect("create unix socket pair");
    let fd = sock.as_raw_fd();
    assert_eq!(tune_socket_send_buffer_fd(fd, i32::MIN), None);
    assert_eq!(tune_socket_send_buffer_fd(fd, -1), None);
    assert_eq!(tune_socket_send_buffer_fd(fd, 0), None);
    let initial = tune_socket_send_buffer_fd(fd, 1).expect("read initial SO_SNDBUF");
    let clamped = tune_socket_send_buffer_fd(fd, i32::MAX).expect("request max SO_SNDBUF");
    assert!(clamped >= initial, "expected clamped={clamped} >= initial={initial}");
}
