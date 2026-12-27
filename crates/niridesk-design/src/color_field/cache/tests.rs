//! Unit tests for the SHA-256 disk-cached color-field module (`codec`, `sha256`, `storage`).
//!
//! ## What This Module Covers
//! - NIST FIPS 180-4 SHA-256 vectors, block/padding boundaries, and streaming `sha256_file`.
//! - Cache JSON round-trip encoding, numeric/schema boundaries, and adversarial Unicode inputs.
//! - End-to-end cache hit/invalidation/self-healing of [`extract_or_load_cached_color_field`].
//! - Symlink (`O_NOFOLLOW`), permission (`0o700`/`0o600`), tmp-cleanup, and size-cap guards.
//!
//! ## Isolation
//! - All filesystem tests operate inside RAII [`TempDir`] subdirectories (`PID + AtomicU64`)
//!   removed automatically on drop, with zero `env::set_var` or hardcoded host paths.

use std::env;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering as AOrd};

use super::super::quantize::{ColorFieldFrame, MAX_CANDIDATE_SEEDS};
use super::codec::{decode_cache_json, encode_cache_json};
use super::storage::{
    MAX_CACHE_JSON_BYTES, next_tmp_seq, read_cached_frame, write_cached_frame_atomic,
};
use super::{default_color_cache_dir, extract_or_load_cached_color_field, sha256_bytes, sha256_file};
use crate::contrast::Rgb;

/// Helper creating a POSIX FIFO without shelling out; returns `false` if unavailable.
fn make_fifo(path: &Path) -> bool {
    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a valid NUL-terminated path buffer kept alive across the call.
    unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) == 0 }
}

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID and monotonic `AtomicU64` sequence number.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, AOrd::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-color-cache-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 17 Bidi / zero-width format characters (ALM, LRM, RLM, LRE..RLO, LRI..PDI, ZW*, WJ, BOM).
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}',
    '\u{FEFF}',
];

/// 18 non-ASCII Unicode `White_Space` code points (excluding C1 NEL `\u{0085}`).
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_control_chars() -> Vec<char> {
    // 32 C0 (0x00..=0x1F) + 1 DEL (0x7F) + 32 C1 (0x80..=0x9F) = 65 control chars.
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn sample_frame() -> ColorFieldFrame {
    ColorFieldFrame {
        seeds: vec![Rgb::hex("#39c5bb"), Rgb::hex("#e05a47")],
        edge_luma_p95: [0.15, 0.35, 0.55, 0.75],
        mean_luma: 0.42,
        luma_hist: [0.0625; 16],
    }
}

#[test]
fn sha256_matches_nist_test_vectors_and_block_boundaries() {
    assert_eq!(
        sha256_bytes(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // FIPS 180-4 448-bit (56-byte) multi-block vector exercising finalize_hex overflow branch.
    assert_eq!(
        sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    // FIPS 180-4 896-bit (112-byte) multi-block vector.
    assert_eq!(
        sha256_bytes(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        ),
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
    );
    // All digests across block/padding transition lengths (55..65, 119..128) must be 64 lowercase hex chars.
    for len in [55_usize, 56, 57, 63, 64, 65, 119, 120, 128] {
        let data = vec![b'a'; len];
        let hex = sha256_bytes(&data);
        assert_eq!(hex.len(), 64, "len={len}");
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }
}

#[test]
fn sha256_file_streams_across_buffer_boundary_and_handles_symlinks_and_errors() {
    let dir = TempDir::new("sha");

    // Empty file matches empty-slice NIST vector.
    let empty = dir.path().join("empty.bin");
    fs::write(&empty, b"").unwrap();
    assert_eq!(sha256_file(&empty).as_deref(), Some(sha256_bytes(b"").as_str()));

    // Exact 64 KiB buffer boundary, +1 byte, and 70_000 bytes.
    for size in [65_536_usize, 65_537, 70_000] {
        let payload: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();
        let blob = dir.path().join(format!("stream-{size}.bin"));
        fs::write(&blob, &payload).unwrap();
        assert_eq!(
            sha256_file(&blob).as_deref(),
            Some(sha256_bytes(&payload).as_str()),
            "size={size}"
        );
    }

    // Legitimate symlinked wallpaper is explicitly supported by sha256_file.
    let real = dir.path().join("real wall 'quoted' & 中文 \u{202E}.bin");
    fs::write(&real, b"wallpaper-symlink-content").unwrap();
    let link = dir.path().join("link.bin");
    symlink(&real, &link).unwrap();
    assert_eq!(
        sha256_file(&link).as_deref(),
        Some(sha256_bytes(b"wallpaper-symlink-content").as_str())
    );

    // Dangling symlink, missing file, and directory must return None.
    let dangling = dir.path().join("dangling.bin");
    symlink(dir.path().join("nonexistent.bin"), &dangling).unwrap();
    assert!(sha256_file(&dangling).is_none());
    assert!(sha256_file(&dir.path().join("missing.bin")).is_none());
    assert!(sha256_file(dir.path()).is_none());
}

#[test]
fn codec_roundtrips_frame_and_rejects_malformed_json() {
    let frame = sample_frame();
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

    // Exact unit bounds (0.0 and 1.0) and -0.0 are valid.
    let zero_one = r##"{"version":"v1","seeds":["#000000","#FFFFFF"],"edge_luma_p95":[0,1,-0.0,1e-2],"mean_luma":1.0,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1]}"##;
    let zo = decode_cache_json(zero_one).expect("unit boundary values decode");
    assert_eq!(zo.seeds.len(), 2);
    assert_eq!(zo.mean_luma, 1.0);
    assert!((zo.edge_luma_p95[3] - 0.01).abs() < 1e-6);

    // Reject empty seeds, invalid hex, missing/truncated keys, and wrong array lengths.
    let bad_cases = [
        r#"{"version":"v1","seeds":[],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"#,
        r##"{"version":"v1","seeds":["#zzzzzz"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4,0.5],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        // Non-finite, out-of-range, malformed tokens, truncated mean_luma, and >MAX_CANDIDATE_SEEDS.
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":NaN,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,inf,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,-inf,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,1.0001,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,-0.0001,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,1e5,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,"bad",0.2,0.3],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#111111","#222222","#333333","#444444","#555555","#666666"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5"##,
    ];
    for (idx, payload) in bad_cases.iter().enumerate() {
        assert!(decode_cache_json(payload).is_none(), "bad case {idx} should fail");
    }

    // Exactly MAX_CANDIDATE_SEEDS (5) succeeds.
    assert_eq!(MAX_CANDIDATE_SEEDS, 5);
    let max_seeds = r##"{"version":"v1","seeds":["#111111","#222222","#333333","#444444","#555555"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert_eq!(decode_cache_json(max_seeds).unwrap().seeds.len(), 5);

    // Non-finite and out-of-range values are clamped/sanitized to 0.0..=1.0 on encode.
    let nan_frame = ColorFieldFrame {
        seeds: vec![Rgb::hex("#39c5bb")],
        edge_luma_p95: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.5],
        mean_luma: -0.5,
        luma_hist: [f32::NAN; 16],
    };
    let sanitized = encode_cache_json(&nan_frame);
    assert!(!sanitized.contains("NaN") && !sanitized.contains("inf"));
    let sanitized_dec = decode_cache_json(&sanitized).expect("sanitized frame decodes");
    assert_eq!(sanitized_dec.edge_luma_p95, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(sanitized_dec.mean_luma, 0.0);
}

#[test]
fn codec_notes_schema_quirks_and_survives_bidi_controls_unicode_ws() {
    // `"version"` must match COLOR_CACHE_SCHEMA_VERSION (`"v1"`).
    for bad_ver in [
        r##"{"version":"v999","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":1,"seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        "{\"version\":\"v1\u{200B}\",\"seeds\":[\"#39c5bb\"],\"edge_luma_p95\":[0,0,0,0],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}",
    ] {
        assert!(decode_cache_json(bad_ver).is_none(), "accepted bad version: {bad_ver}");
    }

    // Reject trailing/leading/double commas, empty or unquoted seeds, and JSON-illegal leading `+` floats.
    for bad_syntax in [
        r##"{"version":"v1","seeds":["#39c5bb","",],"edge_luma_p95":[+0.1,0.2,0.3,0.4],"mean_luma":+0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb",],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":[,"#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb",,"#e05a47"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb",""],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":[""],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":[#39c5bb],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":[""#39c5bb""],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[+0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":+0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.1,0.2,0.3,0.4],"mean_luma":0.5,"luma_hist":[+0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
    ] {
        assert!(decode_cache_json(bad_syntax).is_none(), "accepted bad syntax: {bad_syntax}");
    }
    // RFC 8259 allows `+` inside an exponent (e.g. `1e+0`).
    let exp_plus = r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,1e+0,0.2,0.3],"mean_luma":1e+0,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1e+0]}"##;
    assert!(decode_cache_json(exp_plus).is_some());

    // Full Bidi(17), C0+DEL+C1 controls(65), and Unicode-ws(18) must never panic decoder.
    let controls = all_control_chars();
    assert_eq!(controls.len(), 65);
    let mut junk = String::new();
    junk.extend(BIDI_CHARS);
    junk.extend(UNICODE_WS_CHARS);
    junk.extend(controls);
    let payload_in_extra = format!(
        "{{\"version\":\"v1\",\"note\":\"{junk}\",\"seeds\":[\"#39c5bb\"],\"edge_luma_p95\":[0.1,0.2,0.3,0.4],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"
    );
    assert!(decode_cache_json(&payload_in_extra).is_some());
    assert!(decode_cache_json(&junk).is_none());
}

#[test]
fn shared_color_cache_skips_decode_on_hit_invalidates_and_self_heals() {
    let dir = TempDir::new("e2e");
    let cache_dir = dir.path().join("cache");
    let img_path = dir.path().join("wall.bin");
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
        panic!("decoder must not be called on SHA-256 cache hit");
    })
    .expect("cached load succeeds");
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

    // Corrupting the on-disk cache JSON triggers re-decode and self-heals the entry.
    let v2_hash = sha256_file(&img_path).unwrap();
    let v2_cache = cache_dir.join(format!("{v2_hash}_v1.json"));
    fs::write(&v2_cache, b"{corrupt").unwrap();
    let healed = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        decode_calls.fetch_add(1, AOrd::SeqCst);
        Some(([0xE0, 0x5A, 0x47, 0xFF].repeat(16 * 16), 16, 16))
    })
    .expect("self-heal extraction succeeds");
    assert_eq!(decode_calls.load(AOrd::SeqCst), 3);
    assert!(read_cached_frame(&v2_cache).is_some());
    assert_eq!(healed.seeds.len(), read_cached_frame(&v2_cache).unwrap().seeds.len());

    // `cache_dir = None` bypasses disk cache completely.
    let no_cache = extract_or_load_cached_color_field(None, &img_path, |_| {
        decode_calls.fetch_add(1, AOrd::SeqCst);
        Some(([0x39, 0xC5, 0xBB, 0xFF].repeat(8 * 8), 8, 8))
    });
    assert!(no_cache.is_some());
    assert_eq!(decode_calls.load(AOrd::SeqCst), 4);

    // Decoder returning None yields None and writes no cache file for the new digest.
    let img_fail = dir.path().join("bad.bin");
    fs::write(&img_fail, b"undecodable-bytes").unwrap();
    let fail_hash = sha256_file(&img_fail).unwrap();
    assert!(extract_or_load_cached_color_field(Some(&cache_dir), &img_fail, |_| None).is_none());
    assert!(!cache_dir.join(format!("{fail_hash}_v1.json")).exists());
}

#[test]
fn storage_enforces_modes_symlink_guards_size_cap_and_tmp_cleanup() {
    let dir = TempDir::new("storage");
    let cache_dir = dir.path().join("cache");
    let sample = sample_frame();

    let valid_json = cache_dir.join("valid_v1.json");
    write_cached_frame_atomic(&cache_dir, &valid_json, &sample).unwrap();
    assert_eq!(fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&valid_json).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(read_cached_frame(&valid_json).is_some());

    // Atomic overwrite leaves no leftover `.color-cache-*.tmp` files.
    write_cached_frame_atomic(&cache_dir, &valid_json, &sample).unwrap();
    let leftovers: Vec<_> = fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

    // Renaming onto an existing directory fails cleanly and cleans up the temp file.
    let dir_target = cache_dir.join("occupied-dir");
    fs::create_dir_all(&dir_target).unwrap();
    assert!(write_cached_frame_atomic(&cache_dir, &dir_target, &sample).is_err());
    let leftovers_after_err: Vec<_> = fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers_after_err.is_empty(), "leaked tmp file after rename error");

    // Symlinked target file must be refused on both read and write without altering real target.
    let victim = dir.path().join("victim.json");
    fs::write(&victim, b"DO-NOT-OVERWRITE").unwrap();
    let link_json = cache_dir.join("link_v1.json");
    symlink(&victim, &link_json).unwrap();
    assert!(read_cached_frame(&link_json).is_none());
    assert!(write_cached_frame_atomic(&cache_dir, &link_json, &sample).is_ok());
    assert_eq!(fs::read(&victim).unwrap(), b"DO-NOT-OVERWRITE");

    // Symlinked cache_dir must be refused silently without creating files in the real dir.
    let real_other = dir.path().join("other");
    fs::create_dir_all(&real_other).unwrap();
    let cache_link = dir.path().join("cache-link");
    symlink(&real_other, &cache_link).unwrap();
    let target_through_link = cache_link.join("escaped_v1.json");
    assert!(write_cached_frame_atomic(&cache_link, &target_through_link, &sample).is_ok());
    assert!(!real_other.join("escaped_v1.json").exists());

    // Exact 64 KiB boundary (valid JSON padded with trailing spaces) succeeds; +1 byte fails.
    let mut exact = encode_cache_json(&sample).into_bytes();
    exact.resize(MAX_CACHE_JSON_BYTES as usize, b' ');
    let exact_path = cache_dir.join("exact_64k_v1.json");
    fs::write(&exact_path, &exact).unwrap();
    assert!(read_cached_frame(&exact_path).is_some());

    let huge_json = cache_dir.join("huge_v1.json");
    fs::write(&huge_json, vec![b' '; (MAX_CACHE_JSON_BYTES as usize) + 1]).unwrap();
    assert!(read_cached_frame(&huge_json).is_none());

    // Invalid UTF-8, directory, and missing file must return None.
    let bad_utf8 = cache_dir.join("bad_utf8_v1.json");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0xFD]).unwrap();
    assert!(read_cached_frame(&bad_utf8).is_none());
    assert!(read_cached_frame(&cache_dir).is_none());
    assert!(read_cached_frame(&cache_dir.join("absent_v1.json")).is_none());
}

#[test]
fn codec_canonical_unicode_whitespace_and_parser_quirks() {
    let controls = all_control_chars();
    assert_eq!(BIDI_CHARS.len(), 17);
    assert_eq!(controls.len(), 65);
    assert_eq!(UNICODE_WS_CHARS.len(), 18);

    // Every single one of 17 Bidi, 65 controls, and 18 Unicode WS is rejected inside `"version"`
    // and inside a seed hex token.
    for ch in BIDI_CHARS.into_iter().chain(controls.iter().copied()).chain(UNICODE_WS_CHARS) {
        let bad_ver = format!(
            "{{\"version\":\"v1{ch}\",\"seeds\":[\"#39c5bb\"],\"edge_luma_p95\":[0,0,0,0],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"
        );
        assert!(decode_cache_json(&bad_ver).is_none(), "bad version char {ch:?}");
        let bad_seed = format!(
            "{{\"version\":\"v1\",\"seeds\":[\"#39c{ch}5bb\"],\"edge_luma_p95\":[0,0,0,0],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"
        );
        assert!(decode_cache_json(&bad_seed).is_none(), "bad seed char {ch:?}");
        // Between `"version":` and `"`, only RFC 8259 WS (` `, `\t`, `\r`, `\n`) is accepted.
        let sep_ver = format!(
            "{{\"version\":{ch}\"v1\",\"seeds\":[\"#39c5bb\"],\"edge_luma_p95\":[0,0,0,0],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"
        );
        let expect_ok = matches!(ch, '\t' | '\r' | '\n');
        assert_eq!(decode_cache_json(&sep_ver).is_some(), expect_ok, "version sep {ch:?}");
    }

    // `parse_json_unit_f32` and seed token trimming strictly accept only RFC 8259 WS
    // (` `, `\t`, `\r`, `\n`), rejecting all 18 non-ASCII Unicode WS, `\u{0085}`, `\x0b`, `\x0c`.
    for ws in UNICODE_WS_CHARS.into_iter().chain(['\u{0085}', '\x0b', '\x0c']) {
        let padded = format!(
            "{{\"version\":\"v1\",\"seeds\":[{ws}\"#39c5bb\"{ws}],\"edge_luma_p95\":[{ws}0.1{ws},0.2,0.3,0.4],\"mean_luma\":{ws}0.5{ws},\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"
        );
        assert!(decode_cache_json(&padded).is_none(), "expected reject for non-RFC ws {ws:?}");
    }

    // Strict RFC 8259 numbers reject `.5`, `0.`, `01`, `00.5`, leading `+`, and trailing garbage.
    for bad_num in [
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[.5,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0.,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[01,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[00.5,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5x,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1e]}"##,
    ] {
        assert!(decode_cache_json(bad_num).is_none(), "accepted non-RFC number: {bad_num}");
    }
    // Seeds strictly require exact `#` + 6 ASCII hex digits (no omitted `#` or whitespace).
    for bad_hex in [
        r##"{"version":"v1","seeds":["39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        "{\"version\":\"v1\",\"seeds\":[\"\u{3000}#AABBCC\u{00A0}\"],\"edge_luma_p95\":[0,0,0,0],\"mean_luma\":0.5,\"luma_hist\":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}",
        r##"{"version":"v1","seeds":["#abc"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
        r##"{"version":"v1","seeds":["#39c5bb "],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##,
    ] {
        assert!(decode_cache_json(bad_hex).is_none(), "accepted invalid seed hex: {bad_hex}");
    }

    // Outer `{` .. `}` framing, top-level key scanning, and RFC 8259 whitespace around `:` are enforced.
    let no_braces_trailing = r##""version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}GARBAGE"##;
    assert!(decode_cache_json(no_braces_trailing).is_none());
    let spoofed_ver = r##"{"note":{"version":"v1"},"version":"v999","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(spoofed_ver).is_none());
    let spoofed_nested_only = r##"{"note":{"version":"v1","seeds":["#39c5bb"]},"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(spoofed_nested_only).is_none());
    let rfc_space = r##"{"version" : "v1","seeds": ["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(rfc_space).is_some());
    // Trailing comma, duplicate key, and malformed nested object are rejected.
    let trailing_obj_comma = r##"{"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],}"##;
    assert!(decode_cache_json(trailing_obj_comma).is_none());
    let dup_ver = r##"{"version":"v1","version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(dup_ver).is_none());
    let bad_nested = r##"{"note":{"x":[1,2]},"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(bad_nested).is_some());
    let unclosed_nested = r##"{"note":{"x":[1,2},"version":"v1","seeds":["#39c5bb"],"edge_luma_p95":[0,0,0,0],"mean_luma":0.5,"luma_hist":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"##;
    assert!(decode_cache_json(unclosed_nested).is_none());

    // `encode_cache_json` clamps `seeds.len()` to `MAX_CANDIDATE_SEEDS`; empty seeds are still rejected.
    let mut empty_seeds = sample_frame();
    empty_seeds.seeds.clear();
    assert!(decode_cache_json(&encode_cache_json(&empty_seeds)).is_none());
    let mut too_many = sample_frame();
    too_many.seeds = vec![Rgb::hex("#112233"); MAX_CANDIDATE_SEEDS + 1];
    assert_eq!(decode_cache_json(&encode_cache_json(&too_many)).unwrap().seeds.len(), MAX_CANDIDATE_SEEDS);

    // Verify all 16 `luma_hist` bins sanitize `NaN`/`±Inf`/out-of-range values and `-0.0` round-trips.
    let mut hist_edge = sample_frame();
    hist_edge.mean_luma = -0.0;
    hist_edge.luma_hist = [f32::NAN; 16];
    hist_edge.luma_hist[1] = f32::INFINITY;
    hist_edge.luma_hist[2] = f32::NEG_INFINITY;
    hist_edge.luma_hist[3] = 3.5;
    hist_edge.luma_hist[4] = -0.25;
    let dec = decode_cache_json(&encode_cache_json(&hist_edge)).expect("sanitized hist decodes");
    assert_eq!(dec.mean_luma, 0.0);
    assert_eq!(dec.luma_hist[3], 1.0);
    for (i, &v) in dec.luma_hist.iter().enumerate() {
        if i != 3 {
            assert_eq!(v, 0.0, "bin {i}");
        }
    }
}

#[test]
fn sha256_file_fifo_nonblocking_size_ceiling_and_unicode_filenames() {
    // Verified reference digests (computed with GNU `sha256sum`) at exact padding boundaries.
    assert_eq!(sha256_bytes(&[b'a'; 55]), "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318");
    assert_eq!(sha256_bytes(&[b'a'; 64]), "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb");
    assert_eq!(sha256_bytes(&[b'a'; 120]), "2f3d335432c70b580af0e8e1b3674a7c020d683aa5f73aaaedfdc55af904c21c");

    let dir = TempDir::new("sha-edge");
    // Exact 64 KiB - 1, 128 KiB, and 128 KiB + 1 streaming read buffer boundaries.
    for size in [65_535_usize, 131_072, 131_073] {
        let data: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(17) & 0xff) as u8).collect();
        let p = dir.path().join(format!("b-{size}.bin"));
        fs::write(&p, &data).unwrap();
        assert_eq!(sha256_file(&p).as_deref(), Some(sha256_bytes(&data).as_str()), "size={size}");
    }

    // Sparse file at 128 MiB + 1 hits `meta.len() > MAX_HASH_FILE_BYTES` immediately without I/O.
    let sparse = dir.path().join("sparse-over-cap.bin");
    let f = fs::File::create(&sparse).unwrap();
    f.set_len(128 * 1024 * 1024 + 1).unwrap();
    drop(f);
    assert!(sha256_file(&sparse).is_none());

    // FIFO must not block (`O_NONBLOCK`) and must return None (`!meta.is_file()`).
    let fifo = dir.path().join("pipe.fifo");
    if make_fifo(&fifo) {
        assert!(sha256_file(&fifo).is_none());
        assert!(read_cached_frame(&fifo).is_none());
    }

    // Filename carrying all 17 Bidi + 18 Unicode WS chars hashes identically.
    let name: String = std::iter::once('w').chain(BIDI_CHARS).chain(UNICODE_WS_CHARS).collect();
    let uni_file = dir.path().join(name);
    fs::write(&uni_file, b"unicode-wall-bytes").unwrap();
    assert_eq!(sha256_file(&uni_file).as_deref(), Some(sha256_bytes(b"unicode-wall-bytes").as_str()));
}

#[test]
fn storage_permission_tightening_error_paths_unicode_names_and_seq_monotonicity() {
    let dir = TempDir::new("storage-edge");
    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o755)).unwrap();

    // Pre-existing permissive 0o755 cache_dir is tightened to 0o700 on write.
    let frame = sample_frame();
    let target = cache_dir.join("tighten_v1.json");
    write_cached_frame_atomic(&cache_dir, &target, &frame).unwrap();
    assert_eq!(fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);

    // `target_file` containing all 17 Bidi + 18 Unicode WS chars round-trips cleanly.
    let uni_name: String = "c".chars().chain(BIDI_CHARS).chain(UNICODE_WS_CHARS).chain(".json".chars()).collect();
    let uni_target = cache_dir.join(uni_name);
    write_cached_frame_atomic(&cache_dir, &uni_target, &frame).unwrap();
    assert!(read_cached_frame(&uni_target).is_some());

    // `cache_dir` pointing to a regular file returns Err (cannot mkdir / open as O_DIRECTORY).
    let file_as_dir = dir.path().join("not-a-dir");
    fs::write(&file_as_dir, b"file").unwrap();
    assert!(write_cached_frame_atomic(&file_as_dir, &file_as_dir.join("x.json"), &frame).is_err());

    // NOTE: `write_cached_frame_atomic` intentionally returns `Ok(())` silently when refusing
    // symlinked `cache_dir`/`target_file`, so callers cannot distinguish skip from write success.
    let a = next_tmp_seq();
    let b = next_tmp_seq();
    let c = next_tmp_seq();
    assert!(a < b && b < c);

    // When `sha256_file` returns None (missing input image), `extract_or_load_cached_color_field`
    // still invokes `decode_rgba`, returns `Some(frame)`, and writes no cache entry.
    let e2e_cache = dir.path().join("e2e-miss-hash");
    let missing_img = dir.path().join("missing-wall.bin");
    let got = extract_or_load_cached_color_field(Some(&e2e_cache), &missing_img, |_| {
        Some(([0x39, 0xC5, 0xBB, 0xFF].repeat(8 * 8), 8, 8))
    });
    assert!(got.is_some());
    assert!(!e2e_cache.exists());

    // Symlinked cache_dir passed to `extract_or_load_cached_color_field` still succeeds non-fatally.
    let real_img = dir.path().join("img.bin");
    fs::write(&real_img, b"img-bytes").unwrap();
    let real_target = dir.path().join("real-target");
    fs::create_dir_all(&real_target).unwrap();
    let sym_cache = dir.path().join("sym-cache");
    symlink(&real_target, &sym_cache).unwrap();
    assert!(
        extract_or_load_cached_color_field(Some(&sym_cache), &real_img, |_| {
            Some(([0xE0, 0x5A, 0x47, 0xFF].repeat(8 * 8), 8, 8))
        })
        .is_some()
    );
    assert!(fs::read_dir(&real_target).unwrap().next().is_none());

    // Read-only sanity check of `default_color_cache_dir()` (zero `env::set_var`).
    if let Some(p) = default_color_cache_dir() {
        assert!(p.is_absolute());
        assert!(p.ends_with("niridesk/color-cache"));
    }
}
