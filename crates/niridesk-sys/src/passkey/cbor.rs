//! Strict RFC 8949 / CTAP2 canonical CBOR and COSE EC2/OKP public key codecs.
//!
//! - **What this file owns**:
//!   - [`CborValue`] AST with canonical map-key encoding (shorter encoded key first, then bytewise).
//!   - Bounded [`decode_cbor`] rejecting trailing bytes, indefinite lengths, excessive nesting,
//!     and malformed UTF-8.
//!   - COSE key encoders/decoders for WebAuthn `ES256` (P-256) and `EdDSA` (`Ed25519`).
//! - **Explicitly does NOT own**: Vault persistence (`vault.rs`) or WebAuthn signing (`webauthn.rs`).
//! - **Safety invariants**: Zero `unsafe`, strict byte/depth/item budgets prevent fuzzing DoS.

use std::cmp::Ordering;

use super::PasskeyError;

const MAX_CBOR_BYTES: usize = 65_536;
const MAX_CBOR_DEPTH: usize = 16;
const MAX_CBOR_ITEMS: usize = 512;

/// Subset of RFC 8949 CBOR values needed by WebAuthn / CTAP 2.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CborValue {
    Unsigned(u64),
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborValue>),
    Map(Vec<(CborValue, CborValue)>),
    Bool(bool),
    Null,
}

impl CborValue {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Unsigned(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Unsigned(v) => i64::try_from(*v).ok(),
            Self::Negative(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[CborValue]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&[(CborValue, CborValue)]> {
        match self {
            Self::Map(m) => Some(m),
            _ => None,
        }
    }

    pub fn map_get_int(&self, key: i64) -> Option<&CborValue> {
        let entries = self.as_map()?;
        for (k, v) in entries {
            if k.as_i64() == Some(key) {
                return Some(v);
            }
        }
        None
    }

    pub fn map_get_text(&self, key: &str) -> Option<&CborValue> {
        let entries = self.as_map()?;
        for (k, v) in entries {
            if k.as_text() == Some(key) {
                return Some(v);
            }
        }
        None
    }
}

fn write_head(out: &mut Vec<u8>, major: u8, val: u64) {
    let prefix = major << 5;
    if val < 24 {
        out.push(prefix | (val as u8));
    } else if val <= u8::MAX as u64 {
        out.push(prefix | 24);
        out.push(val as u8);
    } else if val <= u16::MAX as u64 {
        out.push(prefix | 25);
        out.extend_from_slice(&(val as u16).to_be_bytes());
    } else if val <= u32::MAX as u64 {
        out.push(prefix | 26);
        out.extend_from_slice(&(val as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&val.to_be_bytes());
    }
}

fn encode_into(val: &CborValue, out: &mut Vec<u8>, depth: usize) -> Result<(), PasskeyError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(PasskeyError::InvalidCbor("CBOR nesting depth exceeded".into()));
    }
    match val {
        CborValue::Unsigned(u) => write_head(out, 0, *u),
        CborValue::Negative(n) => {
            if *n >= 0 {
                write_head(out, 0, *n as u64);
            } else {
                // RFC 8949 major 1 encodes `-1 - u`.
                let encoded = (-1_i128 - i128::from(*n)) as u64;
                write_head(out, 1, encoded);
            }
        }
        CborValue::Bytes(b) => {
            if b.len() > MAX_CBOR_BYTES {
                return Err(PasskeyError::InvalidCbor(
                    "CBOR byte string exceeds size limit".into(),
                ));
            }
            write_head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborValue::Text(s) => {
            if s.len() > MAX_CBOR_BYTES {
                return Err(PasskeyError::InvalidCbor(
                    "CBOR text string exceeds size limit".into(),
                ));
            }
            write_head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        CborValue::Array(items) => {
            write_head(out, 4, items.len() as u64);
            for item in items {
                encode_into(item, out, depth + 1)?;
            }
        }
        CborValue::Map(entries) => {
            let mut encoded_pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let mut kb = Vec::new();
                let mut vb = Vec::new();
                encode_into(k, &mut kb, depth + 1)?;
                encode_into(v, &mut vb, depth + 1)?;
                encoded_pairs.push((kb, vb));
            }
            // CTAP2 canonical ordering: shorter encoded key first, then lexicographical bytes.
            encoded_pairs.sort_by(|(a, _), (b, _)| match a.len().cmp(&b.len()) {
                Ordering::Equal => a.cmp(b),
                other => other,
            });
            write_head(out, 5, encoded_pairs.len() as u64);
            for (kb, vb) in encoded_pairs {
                out.extend_from_slice(&kb);
                out.extend_from_slice(&vb);
            }
        }
        CborValue::Bool(false) => out.push(0xF4),
        CborValue::Bool(true) => out.push(0xF5),
        CborValue::Null => out.push(0xF6),
    }
    if out.len() > MAX_CBOR_BYTES {
        return Err(PasskeyError::InvalidCbor("CBOR encoded size exceeds limit".into()));
    }
    Ok(())
}

/// Encode a [`CborValue`] into CTAP2 canonical CBOR bytes.
pub fn encode_cbor(val: &CborValue) -> Result<Vec<u8>, PasskeyError> {
    let mut out = Vec::with_capacity(64);
    encode_into(val, &mut out, 0)?;
    Ok(out)
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    items_seen: usize,
}

impl<'a> Decoder<'a> {
    fn take_byte(&mut self) -> Result<u8, PasskeyError> {
        let b = *self
            .buf
            .get(self.pos)
            .ok_or_else(|| PasskeyError::InvalidCbor("unexpected EOF".into()))?;
        self.pos += 1;
        Ok(b)
    }

    fn take_slice(&mut self, len: usize) -> Result<&'a [u8], PasskeyError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| PasskeyError::InvalidCbor("length overflow".into()))?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or_else(|| PasskeyError::InvalidCbor("truncated CBOR payload".into()))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_arg(&mut self, addl: u8) -> Result<u64, PasskeyError> {
        match addl {
            0..=23 => Ok(u64::from(addl)),
            24 => Ok(u64::from(self.take_byte()?)),
            25 => {
                let b = self.take_slice(2)?;
                Ok(u64::from(u16::from_be_bytes([b[0], b[1]])))
            }
            26 => {
                let b = self.take_slice(4)?;
                Ok(u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])))
            }
            27 => {
                let b = self.take_slice(8)?;
                Ok(u64::from_be_bytes([
                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                ]))
            }
            31 => Err(PasskeyError::InvalidCbor("indefinite-length CBOR rejected".into())),
            _ => Err(PasskeyError::InvalidCbor(format!("invalid CBOR additional info: {addl}"))),
        }
    }

    fn decode_value(&mut self, depth: usize) -> Result<CborValue, PasskeyError> {
        if depth > MAX_CBOR_DEPTH {
            return Err(PasskeyError::InvalidCbor("CBOR nesting depth exceeded".into()));
        }
        self.items_seen += 1;
        if self.items_seen > MAX_CBOR_ITEMS {
            return Err(PasskeyError::InvalidCbor("CBOR item count exceeded".into()));
        }
        let ib = self.take_byte()?;
        let major = ib >> 5;
        let addl = ib & 0x1F;
        match major {
            0 => Ok(CborValue::Unsigned(self.read_arg(addl)?)),
            1 => {
                let u = self.read_arg(addl)?;
                let v = i128::from(-1) - i128::from(u);
                i64::try_from(v)
                    .map(CborValue::Negative)
                    .map_err(|_| PasskeyError::InvalidCbor("negative integer underflow".into()))
            }
            2 => {
                let n = usize::try_from(self.read_arg(addl)?)
                    .map_err(|_| PasskeyError::InvalidCbor("byte length overflow".into()))?;
                Ok(CborValue::Bytes(self.take_slice(n)?.to_vec()))
            }
            3 => {
                let n = usize::try_from(self.read_arg(addl)?)
                    .map_err(|_| PasskeyError::InvalidCbor("text length overflow".into()))?;
                let s = std::str::from_utf8(self.take_slice(n)?)
                    .map_err(|_| PasskeyError::InvalidCbor("invalid UTF-8 text".into()))?;
                Ok(CborValue::Text(s.to_string()))
            }
            4 => {
                let n = usize::try_from(self.read_arg(addl)?)
                    .map_err(|_| PasskeyError::InvalidCbor("array length overflow".into()))?;
                if n > MAX_CBOR_ITEMS {
                    return Err(PasskeyError::InvalidCbor("array exceeds item budget".into()));
                }
                let mut out = Vec::with_capacity(n);
                for _ in 0..n {
                    out.push(self.decode_value(depth + 1)?);
                }
                Ok(CborValue::Array(out))
            }
            5 => {
                let n = usize::try_from(self.read_arg(addl)?)
                    .map_err(|_| PasskeyError::InvalidCbor("map length overflow".into()))?;
                if n > MAX_CBOR_ITEMS {
                    return Err(PasskeyError::InvalidCbor("map exceeds item budget".into()));
                }
                let mut out: Vec<(CborValue, CborValue)> = Vec::with_capacity(n);
                for _ in 0..n {
                    let k = self.decode_value(depth + 1)?;
                    if out.iter().any(|(existing, _)| existing == &k) {
                        return Err(PasskeyError::InvalidCbor("duplicate CBOR map key".into()));
                    }
                    let v = self.decode_value(depth + 1)?;
                    out.push((k, v));
                }
                Ok(CborValue::Map(out))
            }
            7 => match addl {
                20 => Ok(CborValue::Bool(false)),
                21 => Ok(CborValue::Bool(true)),
                22 => Ok(CborValue::Null),
                _ => Err(PasskeyError::InvalidCbor(format!("unsupported simple value: {addl}"))),
            },
            _ => Err(PasskeyError::InvalidCbor(format!("unsupported CBOR major type: {major}"))),
        }
    }
}

/// Strictly decode one CBOR item from `bytes`, rejecting trailing bytes and oversized inputs.
pub fn decode_cbor(bytes: &[u8]) -> Result<CborValue, PasskeyError> {
    if bytes.is_empty() {
        return Err(PasskeyError::InvalidCbor("empty CBOR input".into()));
    }
    if bytes.len() > MAX_CBOR_BYTES {
        return Err(PasskeyError::InvalidCbor("CBOR input exceeds size limit".into()));
    }
    let mut dec = Decoder {
        buf: bytes,
        pos: 0,
        items_seen: 0,
    };
    let val = dec.decode_value(0)?;
    if dec.pos != bytes.len() {
        return Err(PasskeyError::InvalidCbor("trailing bytes after CBOR payload".into()));
    }
    Ok(val)
}

/// Encode a COSE EC2 P-256 (`ES256`, alg `-7`) public key map `{1:2, 3:-7, -1:1, -2:x, -3:y}`.
pub fn encode_cose_p256_key(x: &[u8; 32], y: &[u8; 32]) -> Result<Vec<u8>, PasskeyError> {
    encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Unsigned(2)),
        (CborValue::Unsigned(3), CborValue::Negative(-7)),
        (CborValue::Negative(-1), CborValue::Unsigned(1)),
        (CborValue::Negative(-2), CborValue::Bytes(x.to_vec())),
        (CborValue::Negative(-3), CborValue::Bytes(y.to_vec())),
    ]))
}

/// Encode a COSE OKP Ed25519 (`EdDSA`, alg `-8`) public key map `{1:1, 3:-8, -1:6, -2:pub}`.
pub fn encode_cose_ed25519_key(pub_bytes: &[u8; 32]) -> Result<Vec<u8>, PasskeyError> {
    encode_cbor(&CborValue::Map(vec![
        (CborValue::Unsigned(1), CborValue::Unsigned(1)),
        (CborValue::Unsigned(3), CborValue::Negative(-8)),
        (CborValue::Negative(-1), CborValue::Unsigned(6)),
        (CborValue::Negative(-2), CborValue::Bytes(pub_bytes.to_vec())),
    ]))
}

/// Decoded raw public key material from a COSE key map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedCoseKey {
    /// Uncompressed SEC1 P-256 point (`0x04 || x[32] || y[32]`).
    P256Sec1([u8; 65]),
    /// Raw 32-byte Ed25519 public key.
    Ed25519([u8; 32]),
}

/// Decode a COSE EC2 P-256 or OKP Ed25519 public key map for WebAuthn verification.
pub fn decode_cose_public_key(cose_bytes: &[u8]) -> Result<DecodedCoseKey, PasskeyError> {
    let val = decode_cbor(cose_bytes)?;
    let kty = val
        .map_get_int(1)
        .and_then(CborValue::as_i64)
        .ok_or_else(|| PasskeyError::InvalidCbor("COSE key missing kty (1)".into()))?;
    let alg = val
        .map_get_int(3)
        .and_then(CborValue::as_i64)
        .ok_or_else(|| PasskeyError::InvalidCbor("COSE key missing alg (3)".into()))?;
    match (kty, alg) {
        (2, -7) => {
            let crv = val
                .map_get_int(-1)
                .and_then(CborValue::as_i64)
                .ok_or_else(|| PasskeyError::InvalidCbor("COSE P-256 missing crv (-1)".into()))?;
            if crv != 1 {
                return Err(PasskeyError::InvalidCbor(format!(
                    "unsupported COSE EC2 curve: {crv}"
                )));
            }
            let x = val
                .map_get_int(-2)
                .and_then(CborValue::as_bytes)
                .ok_or_else(|| PasskeyError::InvalidCbor("COSE P-256 missing x (-2)".into()))?;
            let y = val
                .map_get_int(-3)
                .and_then(CborValue::as_bytes)
                .ok_or_else(|| PasskeyError::InvalidCbor("COSE P-256 missing y (-3)".into()))?;
            if x.len() != 32 || y.len() != 32 {
                return Err(PasskeyError::InvalidCbor("COSE P-256 coordinate must be 32 bytes".into()));
            }
            let mut sec1 = [0_u8; 65];
            sec1[0] = 0x04;
            sec1[1..33].copy_from_slice(x);
            sec1[33..65].copy_from_slice(y);
            Ok(DecodedCoseKey::P256Sec1(sec1))
        }
        (1, -8) => {
            let crv = val
                .map_get_int(-1)
                .and_then(CborValue::as_i64)
                .ok_or_else(|| PasskeyError::InvalidCbor("COSE Ed25519 missing crv (-1)".into()))?;
            if crv != 6 {
                return Err(PasskeyError::InvalidCbor(format!(
                    "unsupported COSE OKP curve: {crv}"
                )));
            }
            let pub_b = val
                .map_get_int(-2)
                .and_then(CborValue::as_bytes)
                .ok_or_else(|| PasskeyError::InvalidCbor("COSE Ed25519 missing x (-2)".into()))?;
            let arr: [u8; 32] = pub_b
                .try_into()
                .map_err(|_| PasskeyError::InvalidCbor("COSE Ed25519 key must be 32 bytes".into()))?;
            Ok(DecodedCoseKey::Ed25519(arr))
        }
        _ => Err(PasskeyError::InvalidCbor(format!(
            "unsupported COSE kty/alg combination: ({kty}, {alg})"
        ))),
    }
}
