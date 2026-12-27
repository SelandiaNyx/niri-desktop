//! Minimal schema-fixed JSON encoder/decoder for cached [`ColorFieldFrame`] entries.
//!
//! ## What This Module Owns
//! - [`encode_cache_json`]: deterministic, clamped JSON serialization tagged with
//!   [`COLOR_CACHE_SCHEMA_VERSION`].
//! - [`decode_cache_json`]: strict top-level JSON object scanner validating `"version"`,
//!   RFC 8259 number grammar, exact `#RRGGBB` seeds, RFC 8259 whitespace around delimiters,
//!   nested `{}`/`[]` skipping, and rejecting trailing commas, duplicate known keys,
//!   missing `mean_luma`, or mismatched `edge_luma_p95` (4) / `luma_hist` (16) lengths.
//!
//! ## What This Module Does NOT Own
//! - Filesystem I/O, symlink checks, or atomic persistence (owned by `storage`).
//! - SHA-256 content hashing (owned by `sha256`).
//!
//! ## Fault-Isolation Boundaries
//! - Avoids pulling in `serde_json` so `niridesk-design` keeps a minimal dependency footprint.
//! - Any malformed, truncated, or schema-mismatched payload returns `None` so callers fall back
//!   to live color-field extraction without failing.

use super::super::quantize::{ColorFieldFrame, MAX_CANDIDATE_SEEDS};
use super::COLOR_CACHE_SCHEMA_VERSION;
use crate::contrast::Rgb;

const JSON_WS: [char; 4] = [' ', '\t', '\r', '\n'];

#[inline]
fn trim_json_ws(raw: &str) -> &str {
    raw.trim_matches(JSON_WS)
}

/// Clamp a float into `0.0..=1.0`, sanitizing `NaN` / `±Inf` to `0.0` (since `NaN.clamp` stays `NaN`).
#[inline]
fn clamp_unit_finite(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn is_json_ws_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Returns `true` iff `s` matches strict RFC 8259 JSON number grammar:
/// `["-"] ("0" | [1-9][0-9]*) ["." [0-9]+] [("e"|"E") ["+"|"-"] [0-9]+]`.
fn is_rfc8259_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            i += 1;
            while matches!(b.get(i), Some(b'0'..=b'9')) { i += 1; }
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        let frac = i;
        while matches!(b.get(i), Some(b'0'..=b'9')) { i += 1; }
        if i == frac { return false; }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1 + usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        let exp = i;
        while matches!(b.get(i), Some(b'0'..=b'9')) { i += 1; }
        if i == exp { return false; }
    }
    i == b.len()
}

/// Parse a single strict RFC 8259 finite unit-range (`0.0..=1.0`) float.
#[inline]
fn parse_json_unit_f32(raw: &str) -> Option<f32> {
    let trimmed = trim_json_ws(raw);
    if !is_rfc8259_number(trimmed) {
        return None;
    }
    trimmed
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
}

/// Strictly parse `#RRGGBB` (exact `#` + 6 ASCII hex digits, no whitespace or omitted `#`).
#[inline]
fn parse_seed_hex(raw: &str) -> Option<Rgb> {
    let bytes = raw.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    Rgb::from_hex(raw).ok()
}

/// Strictly parse exactly `N` finite unit-range (`0.0..=1.0`) comma-separated floats.
fn parse_unit_array<const N: usize>(raw: &str) -> Option<[f32; N]> {
    let mut out = [0.0_f32; N];
    let mut count = 0_usize;
    for tok in raw.split(',') {
        if count >= N {
            return None;
        }
        out[count] = parse_json_unit_f32(tok)?;
        count += 1;
    }
    (count == N).then_some(out)
}

/// Minimal cursor over UTF-8 JSON bytes respecting string escapes and nested `{}`/`[]` depth.
struct JsonCursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, bytes: src.as_bytes(), pos: 0 }
    }
    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b) if is_json_ws_byte(*b)) {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn consume(&mut self, expected: u8) -> Option<()> {
        (self.peek() == Some(expected)).then(|| self.pos += 1)
    }

    /// Reads a `"..."` string starting at the opening quote and returns its raw inner slice.
    fn read_string_raw(&mut self) -> Option<&'a str> {
        self.consume(b'"')?;
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'\\' => {
                    self.pos += 2;
                    if self.pos > self.bytes.len() {
                        return None;
                    }
                }
                b'"' => {
                    let end = self.pos;
                    self.pos += 1;
                    return self.src.get(start..end);
                }
                _ => self.pos += 1,
            }
        }
        None
    }

    /// Reads a balanced `{...}` or `[...]` container (with matched nesting) and returns its inner slice.
    fn read_balanced_inner(&mut self, open: u8, close: u8) -> Option<&'a str> {
        self.consume(open)?;
        let start = self.pos;
        let mut stack = vec![close];
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'"' => {
                    self.read_string_raw()?;
                }
                b'{' | b'[' => {
                    if stack.len() >= 64 {
                        return None;
                    }
                    stack.push(if b == b'{' { b'}' } else { b']' });
                    self.pos += 1;
                }
                b'}' | b']' => {
                    if stack.pop() != Some(b) {
                        return None;
                    }
                    if stack.is_empty() {
                        let end = self.pos;
                        self.pos += 1;
                        return self.src.get(start..end);
                    }
                    self.pos += 1;
                }
                _ => self.pos += 1,
            }
        }
        None
    }

    /// Reads a scalar token up to the next JSON whitespace, `,`, `}`, or `]`.
    fn read_primitive(&mut self) -> Option<&'a str> {
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if is_json_ws_byte(b) || matches!(b, b',' | b'}' | b']') {
                break;
            }
            self.pos += 1;
        }
        (self.pos > start).then(|| self.src.get(start..self.pos)).flatten()
    }

    /// Skips a single JSON value (string, object, array, or scalar primitive).
    fn skip_value(&mut self) -> Option<()> {
        self.skip_ws();
        match self.peek()? {
            b'"' => { self.read_string_raw()?; }
            b'{' => { self.read_balanced_inner(b'{', b'}')?; }
            b'[' => { self.read_balanced_inner(b'[', b']')?; }
            _ => { self.read_primitive()?; }
        }
        Some(())
    }
}

/// Strictly parses a JSON array of 1..=`MAX_CANDIDATE_SEEDS` quoted `#RRGGBB` hex strings.
fn parse_seeds_array(inner: &str) -> Option<Vec<Rgb>> {
    let mut cur = JsonCursor::new(inner);
    cur.skip_ws();
    cur.peek()?;
    let mut seeds = Vec::new();
    loop {
        cur.skip_ws();
        let raw = cur.read_string_raw()?;
        if seeds.len() >= MAX_CANDIDATE_SEEDS { return None; }
        seeds.push(parse_seed_hex(raw)?);
        cur.skip_ws();
        match cur.peek() {
            Some(b',') => { cur.pos += 1; cur.skip_ws(); cur.peek()?; }
            None => return Some(seeds),
            Some(_) => return None,
        }
    }
}

pub(super) fn encode_cache_json(frame: &ColorFieldFrame) -> String {
    let seeds: Vec<String> = frame.seeds.iter().take(MAX_CANDIDATE_SEEDS)
        .map(|s| format!("\"{}\"", s.to_hex())).collect();
    let edges: Vec<String> = frame.edge_luma_p95.iter()
        .map(|&v| format!("{:.5}", clamp_unit_finite(v))).collect();
    let hist: Vec<String> = frame.luma_hist.iter()
        .map(|&v| format!("{:.5}", clamp_unit_finite(v))).collect();
    format!(
        "{{\"version\":\"{COLOR_CACHE_SCHEMA_VERSION}\",\"seeds\":[{}],\"edge_luma_p95\":[{}],\"mean_luma\":{:.5},\"luma_hist\":[{}]}}\n",
        seeds.join(","), edges.join(","), clamp_unit_finite(frame.mean_luma), hist.join(","),
    )
}

pub(super) fn decode_cache_json(text: &str) -> Option<ColorFieldFrame> {
    let mut cur = JsonCursor::new(text);
    cur.skip_ws();
    cur.consume(b'{')?;
    cur.skip_ws();
    if cur.peek() == Some(b'}') { return None; }

    let (mut version_ok, mut seeds, mut edge_luma_p95, mut mean_luma, mut luma_hist) =
        (false, None, None, None, None);
    loop {
        cur.skip_ws();
        let key = cur.read_string_raw()?;
        cur.skip_ws();
        cur.consume(b':')?;
        cur.skip_ws();

        match key {
            "version" if !version_ok => {
                if cur.read_string_raw()? != COLOR_CACHE_SCHEMA_VERSION { return None; }
                version_ok = true;
            }
            "seeds" if seeds.is_none() => {
                seeds = Some(parse_seeds_array(cur.read_balanced_inner(b'[', b']')?)?);
            }
            "edge_luma_p95" if edge_luma_p95.is_none() => {
                edge_luma_p95 = Some(parse_unit_array::<4>(cur.read_balanced_inner(b'[', b']')?)?);
            }
            "mean_luma" if mean_luma.is_none() => {
                mean_luma = Some(parse_json_unit_f32(cur.read_primitive()?)?);
            }
            "luma_hist" if luma_hist.is_none() => {
                luma_hist = Some(parse_unit_array::<16>(cur.read_balanced_inner(b'[', b']')?)?);
            }
            "version" | "seeds" | "edge_luma_p95" | "mean_luma" | "luma_hist" => return None,
            _ => cur.skip_value()?,
        }

        cur.skip_ws();
        match cur.peek()? {
            b',' => {
                cur.pos += 1;
                cur.skip_ws();
                if cur.peek() == Some(b'}') { return None; }
            }
            b'}' => { cur.pos += 1; break; }
            _ => return None,
        }
    }

    cur.skip_ws();
    if cur.pos != cur.bytes.len() || !version_ok { return None; }
    Some(ColorFieldFrame {
        seeds: seeds?,
        edge_luma_p95: edge_luma_p95?,
        mean_luma: mean_luma?,
        luma_hist: luma_hist?,
    })
}
