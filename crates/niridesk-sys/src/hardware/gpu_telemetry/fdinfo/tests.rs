//! Synthetic fdinfo records only. Distinguish missing fields, stale or
//! incomparable clients, over-capacity engines and a measured idle interval.

use super::*;
use std::time::{Duration, Instant};

const CARD: &str = "0006:05:17.4";

fn read(text: &str) -> DrmFdinfoSnapshot {
    let mut samples = HashMap::new();
    let input = format!("drm-pdev: {CARD}\ndrm-client-id: 15\n{text}");
    assert!(parse_single_drm_fdinfo(&input, CARD, &mut samples));
    samples.remove(CARD).unwrap()
}

#[test]
fn idle_requires_a_counter_pair_from_the_same_client_and_engine() {
    let a = read("drm-cycles-rcs: 0\ndrm-total-cycles-rcs: 7");
    let mut b = read("drm-cycles-rcs: 0\ndrm-total-cycles-rcs: 12");
    let usage = compute_fdinfo_engine_utilization;
    assert_eq!(usage(&a, &b).unwrap().max_busy_percent(), 0.0);
    assert!(usage(&a, &a).is_none());
    assert!(usage(&b, &a).is_none());
    assert!(usage(&DrmFdinfoSnapshot::default(), &b).is_none());
    let different = read("drm-cycles-vcs: 0\ndrm-total-cycles-vcs: 12");
    assert!(usage(&a, &different).is_none());
    let missing = read("drm-cycles-rcs: 2");
    assert!(usage(&a, &missing).is_none());
    let old = b.clients.remove(&15).unwrap();
    b.clients.insert(16, old);
    assert!(usage(&a, &b).is_none());
}

#[test]
fn i915_names_and_capacity_are_applied_before_clamping() {
    let mut before = read(
        "drm-engine-render: 0 ns\ndrm-engine-capacity-render: 2\ndrm-engine-video: 0 ns\ndrm-engine-copy: 0 ns\ndrm-engine-video-enhance: 0 ns",
    );
    let mut after = read(
        "drm-engine-render: 75 ns\ndrm-engine-capacity-render: 2\ndrm-engine-video: 31 ns\ndrm-engine-copy: 14 ns\ndrm-engine-video-enhance: 9 ns",
    );
    let now = Instant::now();
    before.sample_at = Some(now);
    after.sample_at = Some(now + Duration::from_nanos(100));
    let u = compute_fdinfo_engine_utilization(&before, &after).unwrap();
    assert_eq!(u.render_3d_percent, 37.5);
    assert_eq!(u.video_decode_percent, 31.0);
    assert_eq!(u.copy_percent, 14.0);
    assert_eq!(u.video_enhance_percent, 9.0);
    assert!(compute_fdinfo_engine_utilization(&after, &before).is_none());
}

#[test]
fn unsupported_units_duplicate_identifiers_and_invalid_counts_do_not_create_idle_rows() {
    for text in [
        "drm-engine-gfx: 4 ms",
        "drm-engine-gfx: 4 ns junk",
        "drm-engine-gfx: 4 ns\ndrm-engine-capacity-gfx: 0",
        "drm-cycles-rcs: -5",
        "drm-cycles-rcs: 1\ndrm-cycles-rcs: 2",
        "drm-client-id: 15\ndrm-engine-rcs: 0 ns",
        "drm-pdev: other\ndrm-engine-rcs: 0 ns",
    ] {
        let input = format!("drm-pdev: {CARD}\ndrm-client-id: 15\n{text}");
        let mut samples = HashMap::new();
        assert!(!parse_single_drm_fdinfo(&input, CARD, &mut samples));
        assert!(samples.is_empty());
    }
}

#[test]
fn independent_codec_engines_and_other_contribute_without_double_counting() {
    let mut before = read(
        "drm-engine-enc: 20 ns\ndrm-engine-enc_1: 30 ns\ndrm-engine-vpe: 10 ns\ndrm-engine-jpeg: 40 ns\ndrm-engine-dec: 15 ns",
    );
    let mut after = read(
        "drm-engine-enc: 40 ns\ndrm-engine-enc_1: 60 ns\ndrm-engine-vpe: 20 ns\ndrm-engine-jpeg: 75 ns\ndrm-engine-dec: 30 ns",
    );
    let now = Instant::now();
    before.sample_at = Some(now);
    after.sample_at = Some(now + Duration::from_nanos(100));
    let u = compute_fdinfo_engine_utilization(&before, &after).unwrap();
    assert_eq!(u.video_enhance_percent, 30.0);
    assert_eq!(u.video_decode_percent, 35.0);
    assert_eq!(u.max_busy_percent(), 35.0);

    let before = read("drm-cycles-other: 50\ndrm-total-cycles-other: 100");
    let after = read("drm-cycles-other: 85\ndrm-total-cycles-other: 200");
    let u = compute_fdinfo_engine_utilization(&before, &after).unwrap();
    assert_eq!(u.other_percent, 35.0);
    assert_eq!(u.max_busy_percent(), 35.0);
}
