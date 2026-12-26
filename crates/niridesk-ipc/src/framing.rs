//! Binary/JSON wire framing codec for `niridesk-shell` Unix domain socket IPC.
//!
//! Defines the 8-byte `"ND"` frame header (`FRAME_MAGIC`, `PROTOCOL_VERSION`, `WireCodec` tag,
//! little-endian payload length), `IpcError`, and sync/async encode/decode helpers (`write_frame`,
//! `read_frame`, `encode_frame_to_vec`, `decode_frame_from_slice`).
//! Does NOT own RPC message schemas (`protocol.rs`) or socket lifecycle/accept loops (`transport.rs`).
//! Safety invariants: enforces `MAX_FRAME_BYTES` (8 MiB), rejects unknown magic/version/codec bytes,
//! and grows async read buffers incrementally from 64 KiB to prevent rogue-header OOM allocations.

use std::io;

use bincode::Options;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::PROTOCOL_VERSION;

/// 2-byte wire frame magic (`"ND"` = NiriDesk).
pub const FRAME_MAGIC: [u8; 2] = *b"ND";

/// Fixed 8-byte header: `[magic0, magic1, version, codec, len_le0, len_le1, len_le2, len_le3]`.
pub const FRAME_HEADER_LEN: usize = 8;

/// Hard upper bound (8 MiB) on any single IPC frame to prevent OOM under fuzz/monkey testing.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Supported wire serialization formats on `$XDG_RUNTIME_DIR/niridesk-shell.sock`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WireCodec {
    #[default]
    Bincode = 1,
    Json = 2,
}

impl WireCodec {
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Bincode),
            2 => Some(Self::Json),
            _ => None,
        }
    }
}

/// Errors produced during IPC framing, serialization, or Unix socket transport.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("invalid frame magic {0:?} (expected b\"ND\")")]
    InvalidMagic([u8; 2]),

    #[error("unsupported protocol version {found} (expected {PROTOCOL_VERSION})")]
    UnsupportedVersion { found: u8 },

    #[error("unknown wire codec tag {0}")]
    UnknownCodec(u8),

    #[error("IPC frame size {size} bytes exceeds limit {MAX_FRAME_BYTES} bytes")]
    FrameTooLarge { size: usize },

    #[error("unexpected EOF while awaiting IPC response")]
    UnexpectedEof,

    #[error("response request_id mismatch: expected {expected}, got {actual}")]
    RequestIdMismatch { expected: u64, actual: u64 },

    #[error("bincode codec error: {0}")]
    Bincode(#[from] bincode::Error),

    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),
}

fn bincode_config() -> impl Options {
    // Reject trailing garbage bytes inside a wire frame so fuzz/corrupt payloads fail closed
    // instead of silently ignoring extra unparsed data after the valid message.
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .with_limit(MAX_FRAME_BYTES as u64)
}

fn map_bincode_error(err: bincode::Error) -> IpcError {
    if matches!(*err, bincode::ErrorKind::SizeLimit) {
        IpcError::FrameTooLarge {
            size: MAX_FRAME_BYTES.saturating_add(1),
        }
    } else {
        IpcError::Bincode(err)
    }
}

/// Serialize `value` into raw payload bytes (without the 8-byte stream header).
pub fn encode_payload<T: Serialize>(codec: WireCodec, value: &T) -> Result<Vec<u8>, IpcError> {
    let bytes = match codec {
        WireCodec::Bincode => bincode_config().serialize(value).map_err(map_bincode_error)?,
        WireCodec::Json => serde_json::to_vec(value)?,
    };
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge { size: bytes.len() });
    }
    Ok(bytes)
}

/// Deserialize `T` from raw payload bytes (without the 8-byte stream header).
pub fn decode_payload<T: DeserializeOwned>(codec: WireCodec, bytes: &[u8]) -> Result<T, IpcError> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge { size: bytes.len() });
    }
    match codec {
        WireCodec::Bincode => bincode_config()
            .deserialize(bytes)
            .map_err(map_bincode_error),
        WireCodec::Json => Ok(serde_json::from_slice(bytes)?),
    }
}

/// Encode a complete 8-byte-headed wire frame into a single contiguous `Vec<u8>`.
pub fn encode_frame_to_vec<T: Serialize>(codec: WireCodec, value: &T) -> Result<Vec<u8>, IpcError> {
    let payload = encode_payload(codec, value)?;
    let len_u32 = u32::try_from(payload.len()).map_err(|_| IpcError::FrameTooLarge {
        size: payload.len(),
    })?;
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&FRAME_MAGIC);
    frame.push(PROTOCOL_VERSION);
    frame.push(codec as u8);
    frame.extend_from_slice(&len_u32.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Decode a complete wire frame from an in-memory byte slice, returning `(value, codec, consumed_bytes)`.
pub fn decode_frame_from_slice<T: DeserializeOwned>(
    buf: &[u8],
) -> Result<(T, WireCodec, usize), IpcError> {
    if buf.len() < FRAME_HEADER_LEN {
        return Err(IpcError::UnexpectedEof);
    }
    let magic = [buf[0], buf[1]];
    if magic != FRAME_MAGIC {
        return Err(IpcError::InvalidMagic(magic));
    }
    let version = buf[2];
    if version != PROTOCOL_VERSION {
        return Err(IpcError::UnsupportedVersion { found: version });
    }
    let codec = WireCodec::from_byte(buf[3]).ok_or(IpcError::UnknownCodec(buf[3]))?;
    let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge { size: len });
    }
    let total = FRAME_HEADER_LEN
        .checked_add(len)
        .ok_or(IpcError::FrameTooLarge { size: len })?;
    if buf.len() < total {
        return Err(IpcError::UnexpectedEof);
    }
    let decoded = decode_payload(codec, &buf[FRAME_HEADER_LEN..total])?;
    Ok((decoded, codec, total))
}

/// Write a single framed message atomically to an async writer.
pub async fn write_frame<W, T>(writer: &mut W, codec: WireCodec, value: &T) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let frame = encode_frame_to_vec(codec, value)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

/// Read the next framed message from an async reader.
///
/// Returns `Ok(None)` on a clean stream boundary EOF (0 header bytes read).
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<(T, WireCodec)>, IpcError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut header = [0u8; FRAME_HEADER_LEN];
    let first = reader.read(&mut header[..1]).await?;
    if first == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await.map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            IpcError::UnexpectedEof
        } else {
            IpcError::Io(err)
        }
    })?;

    let magic = [header[0], header[1]];
    if magic != FRAME_MAGIC {
        return Err(IpcError::InvalidMagic(magic));
    }
    let version = header[2];
    if version != PROTOCOL_VERSION {
        return Err(IpcError::UnsupportedVersion { found: version });
    }
    let codec = WireCodec::from_byte(header[3]).ok_or(IpcError::UnknownCodec(header[3]))?;
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge { size: len });
    }

    // Grow incrementally from at most 64 KiB so a corrupt/rogue header claiming ~8 MiB followed by
    // immediate EOF cannot force an eager 8 MiB allocation.
    const INITIAL_PAYLOAD_CAP: usize = 64 * 1024;
    let mut payload = Vec::with_capacity(len.min(INITIAL_PAYLOAD_CAP));
    if len > 0 {
        let mut limited = reader.take(len as u64);
        let bytes_read = limited.read_to_end(&mut payload).await?;
        if bytes_read < len {
            return Err(IpcError::UnexpectedEof);
        }
    }

    let value = decode_payload(codec, &payload)?;
    Ok(Some((value, codec)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bincode_decode_rejects_trailing_garbage_bytes() {
        let mut payload = encode_payload(WireCodec::Bincode, &42_u32).expect("encode");
        assert_eq!(
            decode_payload::<u32>(WireCodec::Bincode, &payload).expect("exact payload decodes"),
            42
        );
        payload.push(0xAA);
        assert!(
            decode_payload::<u32>(WireCodec::Bincode, &payload).is_err(),
            "trailing garbage bytes after bincode payload must be rejected"
        );

        let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
        frame.extend_from_slice(&FRAME_MAGIC);
        frame.push(PROTOCOL_VERSION);
        frame.push(WireCodec::Bincode as u8);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        assert!(
            decode_frame_from_slice::<u32>(&frame).is_err(),
            "frame carrying trailing garbage inside length-prefixed bincode payload must fail"
        );
    }

    #[test]
    fn bincode_size_limit_maps_to_frame_too_large() {
        let oversized = vec![0_u8; MAX_FRAME_BYTES];
        assert!(matches!(
            encode_payload(WireCodec::Bincode, &oversized),
            Err(IpcError::FrameTooLarge { .. })
        ));

        // `bincode::DefaultOptions::deserialize` on a short slice rejects forged lengths with
        // `UnexpectedEof` (without allocating); `SizeLimit` itself maps to `FrameTooLarge`.
        let mut fake_len = ((MAX_FRAME_BYTES as u64) + 16).to_le_bytes().to_vec();
        fake_len.extend_from_slice(&[0_u8; 8]);
        assert!(decode_payload::<Vec<u8>>(WireCodec::Bincode, &fake_len).is_err());
        assert!(matches!(
            map_bincode_error(Box::new(bincode::ErrorKind::SizeLimit)),
            IpcError::FrameTooLarge { .. }
        ));
    }
}
