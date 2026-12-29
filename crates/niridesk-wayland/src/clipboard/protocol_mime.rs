//! Clipboard protocol caps, domain enums/errors, secret detection, and MIME negotiation.
//!
//! - **What this file owns**: Size/queue/timeout constants, `DataControlProtocol`,
//!   `ClipboardContentKind`, `ClipboardEvent`, `ClipboardError`, `next_echo_token`,
//!   `record_offer_mime`, `is_secret_selection`, `normalize_mime_for_match`,
//!   `select_preferred_mime`, and `expand_published_mimes`.
//! - **Explicitly does NOT touch**: Never performs POSIX pipe I/O (`pipe_io.rs`) or Wayland
//!   protocol dispatch (`dispatch.rs`).

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use thiserror::Error;
use wayland_client::backend::ObjectId;

/// Hard 16 MiB cap on incoming clipboard selection transfers so rogue clients never exhaust RAM.
pub const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;

/// Maximum wall-clock time spent draining a single selection offer pipe.
pub(super) const PIPE_READ_TIMEOUT: Duration = Duration::from_millis(2500);

/// Maximum wall-clock time spent writing a selection payload to a pasting client.
pub(super) const PIPE_WRITE_TIMEOUT: Duration = Duration::from_millis(2500);

/// Maximum concurrent pipe-writer threads serving paste requests.
pub(super) const MAX_CONCURRENT_PIPE_SENDERS: usize = 8;

/// Caps on incoming `DataOffer` MIME metadata and in-flight pipe reads so rogue Wayland clients
/// cannot exhaust heap memory or file descriptors (`EMFILE`).
pub(super) const MAX_TRACKED_OFFERS: usize = 64;
const MAX_MIMES_PER_OFFER: usize = 128;
pub(super) const MAX_MIME_TYPE_BYTES: usize = 256;
pub(super) const MAX_PENDING_RECEIVES: usize = 32;
pub(super) const MAX_TOTAL_PENDING_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_PENDING_ECHO_TOKENS: usize = 16;

/// Canonical 17-char Unicode Bidi and zero-width formatting character detector.
fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Reject empty, oversize, control-character, or Bidi/zero-width MIME labels so adversarial
/// Wayland clients cannot inject logs, spoof UI labels, or trigger NUL-truncation bugs.
pub(super) fn is_safe_mime_type(mime: &str) -> bool {
    !mime.is_empty()
        && mime.len() <= MAX_MIME_TYPE_BYTES
        && !mime
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
}

fn matches_secret_hint_stripped(raw: &str, target: &str) -> bool {
    let mut it = raw
        .chars()
        .filter(|&c| !c.is_whitespace() && !c.is_control() && !is_bidi_format_char(c));
    for expected in target.chars() {
        match it.next() {
            Some(actual) if actual.eq_ignore_ascii_case(&expected) => {}
            _ => return false,
        }
    }
    it.next().is_none()
}

fn canonical_secret_hint_mime(raw: &str) -> Option<&'static str> {
    if matches_secret_hint_stripped(raw, CONCEALED_HINT_MIME) {
        Some(CONCEALED_HINT_MIME)
    } else if matches_secret_hint_stripped(raw, PASSWORD_MANAGER_HINT_MIME) {
        Some(PASSWORD_MANAGER_HINT_MIME)
    } else {
        None
    }
}

/// A new marker for each selection. The list of advertised MIME types is public,
/// so never expose the shell PID and never reuse an earlier receipt on restart.
/// Obtain the marker before retiring the old source, on the Wayland worker only.
pub(super) fn next_echo_token() -> io::Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("x-niridesk-self-{:032x}", u128::from_le_bytes(bytes)))
}

#[allow(clippy::mutable_key_type)] // Wayland `ObjectId` hashes by immutable wire ID; only liveness flag is atomic.
pub(super) fn record_offer_mime(
    offer_mimes: &mut HashMap<ObjectId, Vec<String>>,
    offer_id: ObjectId,
    mime_type: String,
) {
    if !offer_mimes.contains_key(&offer_id) && offer_mimes.len() >= MAX_TRACKED_OFFERS {
        return;
    }
    // Check secret hints before length/control filtering and preserve them even if the offer
    // already hit `MAX_MIMES_PER_OFFER` so junk MIME padding can never hide a password marker.
    if let Some(secret_hint) = canonical_secret_hint_mime(&mime_type) {
        let list = offer_mimes.entry(offer_id).or_default();
        if !list.iter().any(|m| m.eq_ignore_ascii_case(secret_hint)) {
            if list.len() < MAX_MIMES_PER_OFFER {
                list.push(secret_hint.to_string());
            } else if let Some(last) = list.last_mut() {
                *last = secret_hint.to_string();
            }
        }
        return;
    }
    if !is_safe_mime_type(&mime_type) {
        return;
    }
    let list = offer_mimes.entry(offer_id).or_default();
    if list.len() < MAX_MIMES_PER_OFFER {
        list.push(mime_type);
    }
}

/// KDE / KeePassXC / Bitwarden / 1Password secret selection marker MIME type.
pub const PASSWORD_MANAGER_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// macOS / cross-platform concealed clipboard marker occasionally mirrored onto Wayland.
pub const CONCEALED_HINT_MIME: &str = "x-nspasteboard-concealed-type";

/// Ordered priority list for UTF-8 text clipboard selections.
pub const TEXT_MIME_PRIORITY: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// Ordered priority list for raster image clipboard selections.
pub const IMAGE_MIME_PRIORITY: &[&str] = &["image/png", "image/webp", "image/jpeg"];

/// Active Wayland data-control protocol negotiated with the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataControlProtocol {
    /// Staging `ext_data_control_manager_v1` (preferred on Niri >= 26.04).
    ExtV1,
    /// Fallback `zwlr_data_control_manager_v1` (wlroots / legacy compositors).
    ZwlrV1,
}

/// High-level semantic classification of a clipboard selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardContentKind {
    Text,
    Image,
}

/// Event emitted by the native Wayland clipboard engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardEvent {
    /// New non-secret text or image selection captured within `MAX_CLIPBOARD_BYTES`.
    SelectionCaptured {
        kind: ClipboardContentKind,
        mime_type: String,
        bytes: Vec<u8>,
    },
    /// Selection advertised `x-kde-passwordManagerHint` (`secret`) and was intentionally ignored.
    SecretIgnored,
    /// Selection exceeded `MAX_CLIPBOARD_BYTES` (`16 MiB`) and was safely aborted.
    OversizeRejected {
        mime_type: String,
        limit_bytes: usize,
    },
    /// Selection was cleared on the seat (`selection(None)`).
    Cleared,
}

#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor exposes neither ext_data_control_manager_v1 nor zwlr_data_control_manager_v1")]
    UnsupportedCompositor,

    #[error("compositor exposes no wl_seat for clipboard observation")]
    MissingSeat,

    #[error("clipboard payload ({size} bytes) exceeds 16 MiB limit ({limit} bytes)")]
    PayloadTooLarge { size: usize, limit: usize },

    #[error("clipboard I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("clipboard daemon worker channel closed")]
    ChannelClosed,
}

/// Determine whether an advertised MIME list belongs to a password manager secret entry.
///
/// Any offer advertising `x-kde-passwordManagerHint` (unless an explicit non-`"secret"` hint
/// payload was inspected) or `x-nspasteboard-concealed-type` is treated as confidential so
/// passwords/OTPs never touch disk or logs.
pub fn is_secret_selection(mime_types: &[String], hint_payload: Option<&[u8]>) -> bool {
    let has_concealed = mime_types
        .iter()
        .any(|m| canonical_secret_hint_mime(m) == Some(CONCEALED_HINT_MIME));
    if has_concealed {
        return true;
    }

    let has_kde_hint = mime_types
        .iter()
        .any(|m| canonical_secret_hint_mime(m) == Some(PASSWORD_MANAGER_HINT_MIME));
    if !has_kde_hint {
        return false;
    }

    match hint_payload {
        None => true,
        Some(bytes) => {
            let trimmed = std::str::from_utf8(bytes)
                .unwrap_or("secret")
                .trim_matches(|c: char| c.is_whitespace() || c == '\0')
                .to_ascii_lowercase();
            trimmed.is_empty() || trimmed == "secret" || trimmed == "1" || trimmed == "true"
        }
    }
}

pub(super) fn normalize_mime_for_match(mime: &str) -> String {
    let trimmed = mime.trim();
    if let Some((media, params)) = trimmed.split_once(';') {
        let mut out = media.trim().to_ascii_lowercase();
        for param in params.split(';') {
            let p = param.trim();
            if !p.is_empty() {
                out.push(';');
                out.push_str(&p.to_ascii_lowercase());
            }
        }
        out
    } else if trimmed.eq_ignore_ascii_case("text/plain") {
        "text/plain".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Select the highest-fidelity MIME type supported by NiriDesk from an offer's MIME list.
///
/// Prefers lossless/modern image formats when an image is copied alongside fallback text paths,
/// unless only text MIME types are present.
pub fn select_preferred_mime(mime_types: &[String]) -> Option<(ClipboardContentKind, String)> {
    for &img_mime in IMAGE_MIME_PRIORITY {
        if let Some(found) = mime_types.iter().find(|m| m.eq_ignore_ascii_case(img_mime)) {
            return Some((ClipboardContentKind::Image, found.clone()));
        }
    }
    for &txt_mime in TEXT_MIME_PRIORITY {
        if let Some(found) = mime_types
            .iter()
            .find(|m| normalize_mime_for_match(m) == txt_mime)
        {
            return Some((ClipboardContentKind::Text, found.clone()));
        }
    }
    None
}

/// Build the full list of MIME aliases to advertise when publishing `primary_mime`.
pub fn expand_published_mimes(primary_mime: &str) -> Vec<String> {
    let trimmed = primary_mime.trim();
    let norm = normalize_mime_for_match(trimmed);
    if norm == "text/plain"
        || norm.starts_with("text/plain;")
        || trimmed == "UTF8_STRING"
        || trimmed == "STRING"
        || trimmed == "TEXT"
    {
        vec![
            "text/plain;charset=utf-8".to_string(),
            "UTF8_STRING".to_string(),
            "text/plain".to_string(),
            "STRING".to_string(),
            "TEXT".to_string(),
        ]
    } else if trimmed.is_empty() {
        vec!["text/plain;charset=utf-8".to_string(), "UTF8_STRING".to_string()]
    } else {
        vec![trimmed.to_string()]
    }
}
