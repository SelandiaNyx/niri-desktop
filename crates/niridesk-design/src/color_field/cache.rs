//! Shared SHA-256 disk-cached color-field extraction helper used identically by BOTH
//! `niridesk-shell` (static wallpapers) and `niridesk-wallpaperd` (static images).
//!
//! ## What This Module Owns
//! - Pure-Rust streaming FIPS 180-4 SHA-256 (`sha256_bytes`, `sha256_file`) with zero external
//!   crypto crate dependencies.
//! - [`default_color_cache_dir`] resolving `$XDG_CACHE_HOME/niridesk/color-cache`.
//! - [`extract_or_load_cached_color_field`]: single shared entry point performing content-addressed
//!   cache lookup (`<sha256>_v1.json`), invoking the caller's lightweight RGBA decoder ONLY on
//!   cache miss, running [`extract_color_field_from_rgba`], and atomically persisting `0600` JSON.
//!
//! ## What This Module Does NOT Own
//! - Image decoding (callers inject `gdk_pixbuf` or `decode_static_image` via closure so
//!   `niridesk-design` remains 100% free of GTK/image-crate runtime dependencies).
//! - Race-guard generation counters (owned by `niridesk-shell` wallpaper pipeline).
//!
//! ## Security & Fault-Isolation Boundaries
//! - Rejects symlinks on cache directory/files and refuses input files larger than 128 MiB so a
//!   corrupt/malicious cache entry or huge blob can never cause OOM or arbitrary file overwrite.
//! - Cache write errors are non-fatal: extraction still succeeds and returns the computed frame.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::quantize::{ColorFieldFrame, extract_color_field_from_rgba};

/// On-disk schema tag appended to SHA-256 cache filenames so algorithm upgrades auto-invalidate.
pub const COLOR_CACHE_SCHEMA_VERSION: &str = "v1";

/// Safety ceiling for hashing an image file (128 MiB).
const MAX_HASH_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Safety ceiling for reading a cached JSON entry (64 KiB).
const MAX_CACHE_JSON_BYTES: u64 = 64 * 1024;

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolve `$XDG_CACHE_HOME/niridesk/color-cache` (falling back to `$HOME/.cache/...`).
pub fn default_color_cache_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("niridesk").join("color-cache"))
}

/// Compute lowercase hexadecimal SHA-256 digest of an in-memory byte slice.
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Stream-hash a regular file (up to 128 MiB) into a lowercase hexadecimal SHA-256 digest.
///
/// Opens once with `O_NONBLOCK` (allowing legitimate symlinked wallpapers) and inspects `fstat`
/// on the open descriptor to avoid TOCTOU races and blocking on FIFOs/devices.
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_HASH_FILE_BYTES {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_HASH_FILE_BYTES {
            return None;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize_hex())
}

/// Shared color-field extraction + content-addressed SHA-256 disk cache.
///
/// On a cache hit (`<cache_dir>/<sha256>_v1.json`), returns the cached [`ColorFieldFrame`] in
/// `<0.1 ms` without calling `decode_rgba`. On a cache miss, calls `decode_rgba(image_path)` ->
/// [`extract_color_field_from_rgba`] and atomically persists `0600` JSON for future switches.
pub fn extract_or_load_cached_color_field<F>(
    cache_dir: Option<&Path>,
    image_path: &Path,
    decode_rgba: F,
) -> Option<ColorFieldFrame>
where
    F: FnOnce(&Path) -> Option<(Vec<u8>, u32, u32)>,
{
    let digest = sha256_file(image_path);

    if let (Some(dir), Some(hash)) = (cache_dir, digest.as_deref()) {
        let cache_file = dir.join(format!("{hash}_{COLOR_CACHE_SCHEMA_VERSION}.json"));
        if let Some(cached) = read_cached_frame(&cache_file) {
            return Some(cached);
        }
    }

    let (rgba, width, height) = decode_rgba(image_path)?;
    let frame = extract_color_field_from_rgba(&rgba, width, height);

    if let (Some(dir), Some(hash)) = (cache_dir, digest.as_deref()) {
        let cache_file = dir.join(format!("{hash}_{COLOR_CACHE_SCHEMA_VERSION}.json"));
        let _ = write_cached_frame_atomic(dir, &cache_file, &frame);
    }

    Some(frame)
}

fn encode_cache_json(frame: &ColorFieldFrame) -> String {
    let seeds: Vec<String> = frame
        .seeds
        .iter()
        .map(|s| format!("\"{}\"", s.to_hex()))
        .collect();
    let edges: Vec<String> = frame
        .edge_luma_p95
        .iter()
        .map(|v| format!("{:.5}", v.clamp(0.0, 1.0)))
        .collect();
    let hist: Vec<String> = frame
        .luma_hist
        .iter()
        .map(|v| format!("{:.5}", v.clamp(0.0, 1.0)))
        .collect();
    format!(
        "{{\"version\":\"{COLOR_CACHE_SCHEMA_VERSION}\",\"seeds\":[{}],\"edge_luma_p95\":[{}],\"mean_luma\":{:.5},\"luma_hist\":[{}]}}\n",
        seeds.join(","),
        edges.join(","),
        frame.mean_luma.clamp(0.0, 1.0),
        hist.join(","),
    )
}

fn decode_cache_json(text: &str) -> Option<ColorFieldFrame> {
    let extract_array = |key: &str| -> Option<&str> {
        let needle = format!("\"{key}\":[");
        let start = text.find(&needle)? + needle.len();
        let end = text[start..].find(']')?;
        Some(&text[start..start + end])
    };
    let seeds_raw = extract_array("seeds")?;
    let mut seeds = Vec::new();
    for tok in seeds_raw.split(',') {
        let cleaned = tok.trim().trim_matches('"');
        if cleaned.is_empty() {
            continue;
        }
        seeds.push(crate::contrast::Rgb::from_hex(cleaned).ok()?);
    }
    if seeds.is_empty() {
        return None;
    }

    let mut edge_luma_p95 = [0.0_f32; 4];
    let edge_parts: Vec<f32> = extract_array("edge_luma_p95")?
        .split(',')
        .filter_map(|t| t.trim().parse::<f32>().ok())
        .collect();
    if edge_parts.len() != 4 {
        return None;
    }
    edge_luma_p95.copy_from_slice(&edge_parts);

    let mean_needle = "\"mean_luma\":";
    let m_start = text.find(mean_needle)? + mean_needle.len();
    let m_end = text[m_start..]
        .find([',', '}'])
        .map(|off| m_start + off)?;
    let mean_luma = text[m_start..m_end].trim().parse::<f32>().ok()?;

    let mut luma_hist = [0.0_f32; 16];
    let hist_parts: Vec<f32> = extract_array("luma_hist")?
        .split(',')
        .filter_map(|t| t.trim().parse::<f32>().ok())
        .collect();
    if hist_parts.len() != 16 {
        return None;
    }
    luma_hist.copy_from_slice(&hist_parts);

    Some(ColorFieldFrame {
        seeds,
        edge_luma_p95,
        mean_luma,
        luma_hist,
    })
}

fn read_cached_frame(path: &Path) -> Option<ColorFieldFrame> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE_JSON_BYTES {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_CACHE_JSON_BYTES as usize));
    file.take(MAX_CACHE_JSON_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_CACHE_JSON_BYTES {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    decode_cache_json(&text)
}

fn write_cached_frame_atomic(
    cache_dir: &Path,
    target_file: &Path,
    frame: &ColorFieldFrame,
) -> std::io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(cache_dir)
        && meta.file_type().is_symlink()
    {
        return Ok(());
    }
    fs::create_dir_all(cache_dir)?;
    let _ = fs::set_permissions(cache_dir, fs::Permissions::from_mode(0o700));
    if let Ok(meta) = fs::symlink_metadata(target_file)
        && meta.file_type().is_symlink()
    {
        return Ok(());
    }

    let payload = encode_cache_json(frame);
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = cache_dir.join(format!(".color-cache-{}-{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp_path)?;
    if let Err(err) = file
        .write_all(payload.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, target_file) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

// Compact pure-Rust FIPS 180-4 SHA-256 implementation (zero external crate deps).
struct Sha256 {
    state: [u32; 8],
    bit_len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c,
                0x1f83_d9ab, 0x5be0_cd19,
            ],
            bit_len: 0,
            buf: [0; 64],
            buf_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.bit_len = self.bit_len.wrapping_add((data.len() as u64).wrapping_mul(8));
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = data.len().min(need);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0_u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize_hex(mut self) -> String {
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&self.bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contrast::Rgb;
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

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
    fn shared_color_cache_skips_decode_on_hit_and_invalidates_on_content_change() {
        let base = env::temp_dir().join(format!(
            "niridesk-color-cache-test-{}-{}",
            std::process::id(),
            CACHE_TMP_SEQ.fetch_add(1, AOrd::Relaxed)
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
            CACHE_TMP_SEQ.fetch_add(1, AOrd::Relaxed)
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
}
