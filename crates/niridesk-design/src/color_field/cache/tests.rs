//! Unit tests for the SHA-256 disk-cached color-field module (`codec`, `sha256`, `storage`).
//!
//! ## What This Module Covers
//! - NIST FIPS 180-4 SHA-256 vectors and streaming `sha256_file` across the 64 KiB read buffer.
//! - Cache JSON round-trip encoding and rejection of malformed or incomplete payloads.
//! - End-to-end cache hit/invalidation behavior of [`extract_or_load_cached_color_field`].
//! - Symlink (`O_NOFOLLOW`) and oversized (`> 64 KiB`) rejection in `read_cached_frame`.
//!
//! ## Isolation
//! - All filesystem tests operate inside unique temporary subdirectories removed before returning.

use std::env;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

use super::super::quantize::ColorFieldFrame;
use super::codec::{decode_cache_json, encode_cache_json};
use super::storage::{
    MAX_CACHE_JSON_BYTES, next_tmp_seq, read_cached_frame, write_cached_frame_atomic,
};
use super::{extract_or_load_cached_color_field, sha256_bytes, sha256_file};
use crate::contrast::Rgb;

#[test]
fn sha256_matches_nist_test_vectors() {
    assert_eq!(
        sha256_bytes(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn sha256_file_streams_across_buffer_boundary_and_rejects_missing_or_dir() {
    let base = env::temp_dir().join(format!(
        "niridesk-color-cache-sha-test-{}-{}",
        std::process::id(),
        next_tmp_seq()
    ));
    fs::create_dir_all(&base).unwrap();

    let payload: Vec<u8> = (0..70_000_usize)
        .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
        .collect();
    let blob = base.join("stream.bin");
    fs::write(&blob, &payload).unwrap();

    assert_eq!(
        sha256_file(&blob).as_deref(),
        Some(sha256_bytes(&payload).as_str())
    );
    assert!(sha256_file(&base.join("missing.bin")).is_none());
    assert!(sha256_file(&base).is_none());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn codec_roundtrips_frame_and_rejects_malformed_json() {
    let frame = ColorFieldFrame {
        seeds: vec![Rgb::hex("#39c5bb"), Rgb::hex("#e05a47")],
        edge_luma_p95: [0.15, 0.35, 0.55, 0.75],
        mean_luma: 0.42,
        luma_hist: [0.0625; 16],
    };
    let encoded = encode_cache_json(&frame);
    let decoded = decode_cache_json(&encoded).expect("valid encoded frame decodes");
    assert_eq!(decoded.seeds, frame.seeds);
    assert!((decoded.mean_luma - frame.mean_luma).abs() < 1e-4);
    for (got, want) in decoded.edge_luma_p95.iter().zip(&frame.edge_luma_p95) {
        assert!((got - want).abs() < 1e-4);
    }
    for (got, want) in decoded.luma_hist.iter().zip(&frame.luma_hist) {
        assert!((got - want).abs() < 1e-4);
    }

    assert!(
        decode_cache_json(
            r#"{"version":"v1","seeds":[],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"#
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#zzzzzz"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0.1,0.2]}"##
        )
        .is_none()
    );
    // Reject non-finite, out-of-range, malformed array tokens, and excessive seed counts.
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":NaN,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,inf,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,1.5,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,"bad",0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );
    assert!(
        decode_cache_json(
            r##"{"version":"v1","seeds":["#111111","#222222","#333333","#444444","#555555","#666666"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##
        )
        .is_none()
    );

    let nan_frame = ColorFieldFrame {
        seeds: vec![Rgb::hex("#39c5bb")],
        edge_luma_p95: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5],
        mean_luma: f32::NAN,
        luma_hist: [f32::NAN; 16],
    };
    let sanitized = encode_cache_json(&nan_frame);
    assert!(!sanitized.contains("NaN") && !sanitized.contains("inf"));
    assert!(decode_cache_json(&sanitized).is_some());
}

#[test]
fn shared_color_cache_skips_decode_on_hit_and_invalidates_on_content_change() {
    let base = env::temp_dir().join(format!(
        "niridesk-color-cache-test-{}-{}",
        std::process::id(),
        next_tmp_seq()
    ));
    let cache_dir = base.join("cache");
    let img_path = base.join("wall.bin");
    fs::create_dir_all(&base).unwrap();
    fs::write(&img_path, b"wallpaper-v1-bytes").unwrap();

    let decode_calls = AtomicUsize::new(0);
    let first = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        decode_calls.fetch_add(1, AOrd::SeqCst);
        let mut rgba = vec![0_u8; 64 * 36 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [0x39, 0xC5, 0xBB, 0xFF];
        }
        Some((rgba, 64, 36))
    })
    .expect("first extraction succeeds");
    assert_eq!(decode_calls.load(AOrd::SeqCst), 1);

    // Second call with identical image content must hit cache and NOT invoke decoder.
    let second = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        decode_calls.fetch_add(1, AOrd::SeqCst);
        panic!("decoder must not be called on SHA-256 cache hit");
    })
    .expect("cached load succeeds");
    assert_eq!(decode_calls.load(AOrd::SeqCst), 1);
    assert_eq!(first.seeds, second.seeds);
    assert!((first.mean_luma - second.mean_luma).abs() < 1e-4);

    // Changing file content invalidates the SHA-256 key and re-extracts.
    fs::write(&img_path, b"wallpaper-v2-different-bytes").unwrap();
    let third = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        decode_calls.fetch_add(1, AOrd::SeqCst);
        let mut rgba = vec![0_u8; 64 * 36 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [0xE0, 0x5A, 0x47, 0xFF];
        }
        Some((rgba, 64, 36))
    })
    .expect("re-extraction succeeds");
    assert_eq!(decode_calls.load(AOrd::SeqCst), 2);
    assert!(third.primary_seed().delta_e_oklab(Rgb::hex("#e05a47")) < 0.08);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn read_cached_frame_rejects_symlinks_and_oversized_entries() {
    let base = env::temp_dir().join(format!(
        "niridesk-color-cache-guards-test-{}-{}",
        std::process::id(),
        next_tmp_seq()
    ));
    fs::create_dir_all(&base).unwrap();

    let sample = ColorFieldFrame {
        seeds: vec![Rgb::hex("#39c5bb")],
        edge_luma_p95: [0.2, 0.3, 0.4, 0.5],
        mean_luma: 0.35,
        luma_hist: [0.0625; 16],
    };
    let valid_json = base.join("valid_v1.json");
    write_cached_frame_atomic(&base, &valid_json, &sample).unwrap();
    assert!(read_cached_frame(&valid_json).is_some());

    let link_json = base.join("link_v1.json");
    std::os::unix::fs::symlink(&valid_json, &link_json).unwrap();
    assert!(
        read_cached_frame(&link_json).is_none(),
        "cache reader must reject symlinked entries via O_NOFOLLOW"
    );

    let huge_json = base.join("huge_v1.json");
    fs::write(&huge_json, vec![b' '; (MAX_CACHE_JSON_BYTES as usize) + 1]).unwrap();
    assert!(
        read_cached_frame(&huge_json).is_none(),
        "cache reader must reject oversized entries (> 64 KiB)"
    );

    let _ = fs::remove_dir_all(&base);
}
