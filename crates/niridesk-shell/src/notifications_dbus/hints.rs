//! Freedesktop notification hint extraction, map bounds checking, and overflow-safe
//! `image-data` / `icon_data` dimension validation.
//!
//! - **Owns**: `normalize_urgency_hint`, `extract_sync_tag`, `extract_category_hint`,
//!   `extract_desktop_entry_hint`, `check_hints_limits`, and `validate_image_data_hint`.
//! - **Does NOT own**: D-Bus signal emission or notification persistence.
//! - **Safety**: Every `image-data` dimension multiplication/addition uses `checked_mul` /
//!   `checked_add`, strictly validates `bits_per_sample == 8`, channel counts, rowstride, and
//!   byte limits (`MAX_IMAGE_DIMENSION`, `MAX_IMAGE_DATA_BYTES`), with zero `unsafe` and zero panics.

use std::collections::HashMap;

use zbus::{OwnedVariant, Signature, Variant};

use super::limits::{
    MAX_CATEGORY_CHARS, MAX_DESKTOP_ENTRY_CHARS, MAX_HINTS_ENTRIES, MAX_HINT_KEY_BYTES,
    MAX_IMAGE_DATA_BYTES, MAX_IMAGE_DIMENSION, MAX_RAW_HINT_STR_BYTES, MAX_SYNC_TAG_CHARS,
};
use super::sanitize::{sanitize_raw_wire_id, validate_wire_key_exact};

/// Validated metadata for a Freedesktop `(iiibiiay)` `image-data` / `image_data` / `icon_data` hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageDataMeta {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rowstride: usize,
    pub(crate) has_alpha: bool,
    pub(crate) bits_per_sample: u8,
    pub(crate) channels: u8,
    pub(crate) data_len: usize,
}

/// Reject oversized hint dictionaries or excessively long hint keys before inspecting values.
pub(crate) fn check_hints_limits(hints: &HashMap<String, OwnedVariant>) -> Result<(), zbus::fdo::Error> {
    if hints.len() > MAX_HINTS_ENTRIES {
        return Err(zbus::fdo::Error::LimitsExceeded(
            "too many notification hints".into(),
        ));
    }
    if hints.keys().any(|k| k.len() > MAX_HINT_KEY_BYTES) {
        return Err(zbus::fdo::Error::InvalidArgs(
            "notification hint key exceeds limit".into(),
        ));
    }
    Ok(())
}

/// Normalize the `urgency` hint according to the Desktop Notifications Spec & NiriDesk contract:
/// - Missing or wrong `Variant` type (anything other than D-Bus byte `y` / `Variant::U8`) -> Low (`0`).
/// - Byte `0` -> Low (`0`), `1` -> Normal (`1`), `2` -> Critical (`2`).
/// - Out-of-range byte `3..=255` -> Normal (`1`).
pub fn normalize_urgency_hint(hints: &HashMap<String, OwnedVariant>) -> u8 {
    let Some(raw) = hints.get("urgency") else {
        return 0;
    };
    match &**raw {
        Variant::U8(0) => 0,
        Variant::U8(1) => 1,
        Variant::U8(2) => 2,
        Variant::U8(3..=u8::MAX) => 1,
        _ => 0,
    }
}

/// Extract optional synchronous replacement key (`x-canonical-private-synchronous`, `synchronous`,
/// or `x-dunst-stack-tag`), bounded and sanitized against Bidi/control injection.
pub fn extract_sync_tag(hints: &HashMap<String, OwnedVariant>) -> Option<String> {
    for key in [
        "x-canonical-private-synchronous",
        "synchronous",
        "x-dunst-stack-tag",
    ] {
        if let Some(val) = hints.get(key)
            && let Variant::Str(s) = &**val
            && let Some(clean) = validate_wire_key_exact(s.as_str(), MAX_SYNC_TAG_CHARS)
        {
            return Some(clean);
        }
    }
    None
}

/// Extract optional `category` string hint.
pub fn extract_category_hint(hints: &HashMap<String, OwnedVariant>) -> String {
    if let Some(val) = hints.get("category")
        && let Variant::Str(s) = &**val
    {
        return sanitize_raw_wire_id(s.as_str(), MAX_RAW_HINT_STR_BYTES, MAX_CATEGORY_CHARS);
    }
    String::new()
}

/// Extract optional `desktop-entry` string hint for SwayNC-compatible rule matching.
pub fn extract_desktop_entry_hint(hints: &HashMap<String, OwnedVariant>) -> String {
    for key in ["desktop-entry", "desktop_entry"] {
        if let Some(val) = hints.get(key)
            && let Variant::Str(s) = &**val
        {
            let clean =
                sanitize_raw_wire_id(s.as_str(), MAX_RAW_HINT_STR_BYTES, MAX_DESKTOP_ENTRY_CHARS);
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    String::new()
}

/// Returns `true` when any Freedesktop image payload hint key is present in `hints`.
pub(super) fn has_image_data_hint(hints: &HashMap<String, OwnedVariant>) -> bool {
    ["image-data", "image_data", "icon_data"]
        .iter()
        .any(|k| hints.contains_key(*k))
}

/// Validate an optional Freedesktop `(iiibiiay)` `image-data` / `image_data` / `icon_data` hint
/// using overflow-checked dimension multiplication and strict memory caps.
///
/// Returns `None` if no image hint is present or if any field is malformed, negative, inconsistent,
/// overflows, or exceeds [`MAX_IMAGE_DIMENSION`] / [`MAX_IMAGE_DATA_BYTES`].
pub(crate) fn validate_image_data_hint(
    hints: &HashMap<String, OwnedVariant>,
) -> Option<ImageDataMeta> {
    let raw = ["image-data", "image_data", "icon_data"]
        .iter()
        .find_map(|key| hints.get(*key))?;

    let Variant::Structure(structure) = &**raw else {
        return None;
    };
    let fields = structure.fields();
    if fields.len() != 7 {
        return None;
    }

    let (
        Variant::I32(raw_w),
        Variant::I32(raw_h),
        Variant::I32(raw_rowstride),
        Variant::Bool(has_alpha),
        Variant::I32(raw_bps),
        Variant::I32(raw_channels),
        Variant::Array(data_array),
    ) = (
        &fields[0], &fields[1], &fields[2], &fields[3], &fields[4], &fields[5], &fields[6],
    )
    else {
        return None;
    };

    if !matches!(data_array.element_signature(), Signature::U8) {
        return None;
    }

    let width = u32::try_from(*raw_w).ok()?;
    let height = u32::try_from(*raw_h).ok()?;
    let rowstride = usize::try_from(*raw_rowstride).ok()?;
    let bits_per_sample = u8::try_from(*raw_bps).ok()?;
    let channels = u8::try_from(*raw_channels).ok()?;

    if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return None;
    }
    if bits_per_sample != 8 {
        return None;
    }
    let expected_channels = if *has_alpha { 4_u8 } else { 3_u8 };
    if channels != expected_channels {
        return None;
    }

    let bytes_per_sample = usize::from(bits_per_sample / 8);
    let bytes_per_pixel = usize::from(channels).checked_mul(bytes_per_sample)?;
    let width_usize = usize::try_from(width).ok()?;
    let height_usize = usize::try_from(height).ok()?;
    let min_rowstride = width_usize.checked_mul(bytes_per_pixel)?;
    if rowstride < min_rowstride {
        return None;
    }

    // Exact minimum length per Freedesktop spec: last row may omit trailing padding bytes.
    let prior_rows_bytes = height_usize.checked_sub(1)?.checked_mul(rowstride)?;
    let min_data_len = prior_rows_bytes.checked_add(min_rowstride)?;
    let max_expected_bytes = height_usize.checked_mul(rowstride)?;
    if min_data_len > MAX_IMAGE_DATA_BYTES || max_expected_bytes > MAX_IMAGE_DATA_BYTES {
        return None;
    }

    let data_len = data_array.len();
    if data_len < min_data_len || data_len > MAX_IMAGE_DATA_BYTES {
        return None;
    }

    Some(ImageDataMeta {
        width,
        height,
        rowstride,
        has_alpha: *has_alpha,
        bits_per_sample,
        channels,
        data_len,
    })
}
