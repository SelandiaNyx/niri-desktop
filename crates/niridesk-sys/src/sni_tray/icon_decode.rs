//! SNI `ARGB32` pixmap conversion (`RGBA8` / premultiplied `BGRA8`), mip selection,
//! service registration string parsing, and zvariant extraction helpers.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use zbus::{OwnedVariant, Variant};

use super::dbusmenu::unwrap_variant;
use super::item_proxy::SniToolTip;
use super::{
    MAX_MENU_PROPS_ENTRIES, MAX_PIXMAP_BYTES, MAX_PIXMAP_CANDIDATES, MAX_PIXMAP_DIMENSION,
    MAX_SERVICE_ADDRESS_BYTES, MAX_TRAY_TITLE_CHARS, MAX_TRAY_TOOLTIP_CHARS,
    SNI_DEFAULT_ITEM_OBJECT_PATH, SniError, is_disallowed_control_or_bidi,
    sanitize_multiline_text, sanitize_single_line_text, sanitize_sni_icon_name,
    validate_dbus_target,
};

// ============================================================================
// 1. Pixel Format Conversion (`IconPixmap` Network-Order ARGB32 -> RGBA8 / BGRA8)
// ============================================================================

/// Convert SNI `IconPixmap` network-byte-order `ARGB32` (`[A, R, G, B]` per pixel)
/// into straight-alpha `RGBA8` (`[R, G, B, A]`, suitable for `gdk4::MemoryFormat::R8g8b8a8`).
///
/// Output allocation is strictly capped at [`MAX_PIXMAP_BYTES`] to guard against oversized inputs.
pub fn argb32_be_to_rgba8_straight(argb_be: &[u8]) -> Vec<u8> {
    let (pixels, _) = argb_be.as_chunks::<4>();
    let bounded = &pixels[..pixels.len().min(MAX_PIXMAP_BYTES / 4)];
    let Some(byte_len) = bounded.len().checked_mul(4) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(byte_len).is_err() {
        return Vec::new();
    }
    for &[a, r, g, b] in bounded {
        out.extend_from_slice(&[r, g, b, a]);
    }
    out
}

/// Convert SNI `IconPixmap` network-byte-order `ARGB32` (`[A, R, G, B]` per pixel)
/// into premultiplied little-endian Cairo `Format::ARgb32` (`[B_pre, G_pre, R_pre, A]` on x86_64).
///
/// Output allocation is strictly capped at [`MAX_PIXMAP_BYTES`] to guard against oversized inputs.
pub fn argb32_be_to_cairo_bgra8_premultiplied(argb_be: &[u8]) -> Vec<u8> {
    let (pixels, _) = argb_be.as_chunks::<4>();
    let bounded = &pixels[..pixels.len().min(MAX_PIXMAP_BYTES / 4)];
    let Some(byte_len) = bounded.len().checked_mul(4) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(byte_len).is_err() {
        return Vec::new();
    }
    for &[a_u8, r_u8, g_u8, b_u8] in bounded {
        let a = u32::from(a_u8);
        let r = ((u32::from(r_u8) * a + 127) / 255) as u8;
        let g = ((u32::from(g_u8) * a + 127) / 255) as u8;
        let b = ((u32::from(b_u8) * a + 127) / 255) as u8;
        out.extend_from_slice(&[b, g, r, a_u8]);
    }
    out
}

/// Validate `width`/`height` bounds (`1..=MAX_PIXMAP_DIMENSION`) and return checked byte count
/// capped at [`MAX_PIXMAP_BYTES`].
pub(super) fn checked_pixmap_byte_len(width: i32, height: i32) -> Option<usize> {
    if width <= 0
        || height <= 0
        || width > MAX_PIXMAP_DIMENSION
        || height > MAX_PIXMAP_DIMENSION
    {
        return None;
    }
    let needed = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    (needed <= MAX_PIXMAP_BYTES).then_some(needed)
}

/// Decoded SNI `IconPixmap` ready for GTK4 `MemoryTexture` (`rgba8`) or Cairo (`bgra8_premultiplied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniIconPixmap {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha `R8G8B8A8` (`width * height * 4` bytes).
    pub rgba8: Vec<u8>,
    /// Premultiplied `B8G8R8A8` (`width * height * 4` bytes) for Cairo `Format::ARgb32`.
    pub cairo_bgra8_premultiplied: Vec<u8>,
}

impl SniIconPixmap {
    pub fn from_argb32_network_order(width: i32, height: i32, argb_be: &[u8]) -> Option<Self> {
        let needed = checked_pixmap_byte_len(width, height)?;
        if argb_be.len() < needed {
            return None;
        }
        let w = width as u32;
        let h = height as u32;
        let slice = &argb_be[..needed];
        let rgba8 = argb32_be_to_rgba8_straight(slice);
        let cairo_bgra8_premultiplied = argb32_be_to_cairo_bgra8_premultiplied(slice);
        if rgba8.len() != needed || cairo_bgra8_premultiplied.len() != needed {
            return None;
        }
        Some(Self {
            width: w,
            height: h,
            rgba8,
            cairo_bgra8_premultiplied,
        })
    }
}

/// Select the sharpest SNI pixmap near `preferred_px` (defaulting to `24..=48` logical icon size).
pub fn select_best_sni_pixmap(
    candidates: &[(i32, i32, Vec<u8>)],
    preferred_px: u32,
) -> Option<SniIconPixmap> {
    let target = preferred_px.max(16) as i32;
    let mut best_ge: Option<(i32, SniIconPixmap)> = None;
    let mut best_lt: Option<(i32, SniIconPixmap)> = None;

    for (w, h, bytes) in candidates.iter().take(MAX_PIXMAP_CANDIDATES) {
        let Some(needed) = checked_pixmap_byte_len(*w, *h) else {
            continue;
        };
        if bytes.len() < needed {
            continue;
        }
        let dim = (*w).max(*h);
        let is_better = if dim >= target {
            best_ge.as_ref().is_none_or(|(prev_dim, _)| dim < *prev_dim)
        } else {
            best_ge.is_none() && best_lt.as_ref().is_none_or(|(prev_dim, _)| dim > *prev_dim)
        };
        if !is_better {
            continue;
        }
        let Some(decoded) = SniIconPixmap::from_argb32_network_order(*w, *h, bytes) else {
            continue;
        };
        if dim >= target {
            best_ge = Some((dim, decoded));
        } else {
            best_lt = Some((dim, decoded));
        }
    }

    best_ge.or(best_lt).map(|(_, pix)| pix)
}

// ============================================================================
// 2. SNI Service Registration Address Normalization
// ============================================================================

/// Parsed canonical SNI item address (`"<bus_name><object_path>"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SniServiceAddress {
    /// Canonical string exposed in `RegisteredStatusNotifierItems` (e.g. `":1.84/StatusNotifierItem"`).
    pub registered_id: String,
    /// D-Bus destination bus name (`":1.84"` or `"org.kde.StatusNotifierItem-1234-1"`).
    pub bus_name: String,
    /// D-Bus object path (e.g. `"/StatusNotifierItem"` or `"/org/ayatana/NotificationItem/Fcitx"`).
    pub object_path: String,
    /// Resolved unique bus owner (`":1.84"`) used by `NameOwnerChanged` disconnect pruning.
    pub unique_owner: Option<String>,
}

/// Parse all three real-world `RegisterStatusNotifierItem(service)` argument conventions:
/// 1. Object-path only (`"/StatusNotifierItem"`, `"/org/ayatana/NotificationItem/app"`) + caller `sender` (`":1.42"`).
/// 2. Bus-name only (`":1.42"`, `"org.kde.StatusNotifierItem-999-1"`) -> defaults object path to `"/StatusNotifierItem"`.
/// 3. Combined `"<bus_name>/<object_path>"` (`":1.42/StatusNotifierItem"`).
pub fn parse_sni_service_registration(
    raw_service: &str,
    caller_sender: Option<&str>,
) -> Result<SniServiceAddress, SniError> {
    if raw_service.len() > MAX_SERVICE_ADDRESS_BYTES
        || raw_service.chars().any(is_disallowed_control_or_bidi)
    {
        return Err(SniError::InvalidServiceAddress(
            "service address exceeds limit or contains disallowed chars".into(),
        ));
    }
    if caller_sender.is_some_and(|s| {
        s.len() > MAX_SERVICE_ADDRESS_BYTES || s.chars().any(is_disallowed_control_or_bidi)
    }) {
        return Err(SniError::InvalidServiceAddress(
            "caller sender exceeds limit or contains disallowed chars".into(),
        ));
    }
    let trimmed = raw_service.trim();
    if trimmed.is_empty() {
        return Err(SniError::InvalidServiceAddress("empty service".into()));
    }

    let (bus_name, object_path) = if trimmed.starts_with('/') {
        let sender = caller_sender
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SniError::InvalidServiceAddress(format!(
                    "object-path registration '{trimmed}' missing D-Bus sender header"
                ))
            })?;
        (sender.to_string(), trimmed.to_string())
    } else if let Some(slash_idx) = trimmed.find('/') {
        let bus = trimmed[..slash_idx].trim();
        let path = trimmed[slash_idx..].trim();
        if bus.is_empty() || !path.starts_with('/') {
            return Err(SniError::InvalidServiceAddress(trimmed.to_string()));
        }
        (bus.to_string(), path.to_string())
    } else {
        (
            trimmed.to_string(),
            SNI_DEFAULT_ITEM_OBJECT_PATH.to_string(),
        )
    };

    if !validate_dbus_target(&bus_name, &object_path) {
        return Err(SniError::InvalidServiceAddress(format!(
            "invalid bus name or object path '{bus_name}{object_path}'"
        )));
    }

    let unique_owner = if bus_name.starts_with(':') {
        Some(bus_name.clone())
    } else {
        caller_sender
            .map(str::trim)
            .filter(|s| s.starts_with(':'))
            .map(ToOwned::to_owned)
    };

    let registered_id = format!("{bus_name}{object_path}");
    Ok(SniServiceAddress {
        registered_id,
        bus_name,
        object_path,
        unique_owner,
    })
}

/// Split an entry from `RegisteredStatusNotifierItems` into `(bus_name, object_path)`.
pub fn split_registered_sni_id(registered_id: &str) -> Result<(String, String), SniError> {
    // Object-path registration accepts a full-length path. The watcher then
    // prefixes the exporter's unique name, so a canonical ID may exceed the
    // inbound message limit. Validate both fields without widening registration.
    if registered_id.len() > MAX_SERVICE_ADDRESS_BYTES
        && registered_id.len() <= 2 * MAX_SERVICE_ADDRESS_BYTES
        && registered_id.starts_with(':')
        && let Some(slash) = registered_id.find('/')
    {
        let (name, path) = registered_id.split_at(slash);
        if validate_dbus_target(name, path) {
            return Ok((name.to_owned(), path.to_owned()));
        }
    }
    let addr = parse_sni_service_registration(registered_id, None)?;
    Ok((addr.bus_name, addr.object_path))
}


// ============================================================================
// Variant Extraction Helpers (`zbus 6.6` `Variant` / `OwnedVariant`)
// ============================================================================

pub(super) fn owned_variant_to_string(v: &OwnedVariant) -> Option<String> {
    variant_to_string(v)
}

pub(super) fn owned_variant_to_bool(v: &OwnedVariant) -> Option<bool> {
    variant_to_bool(v)
}

pub(super) fn variant_to_string(v: &Variant<'_>) -> Option<String> {
    match unwrap_variant(v) {
        Variant::Str(s) => Some(s.as_str().to_string()),
        Variant::ObjectPath(p) => Some(p.as_str().to_string()),
        Variant::Signature(sig) => Some(sig.to_string()),
        _ => None,
    }
}

pub(super) fn variant_to_bool(v: &Variant<'_>) -> Option<bool> {
    match unwrap_variant(v) {
        Variant::Bool(b) => Some(*b),
        Variant::U8(n) => Some(*n != 0),
        Variant::I32(n) => Some(*n != 0),
        _ => None,
    }
}

pub(super) fn variant_to_i32(v: &Variant<'_>) -> Option<i32> {
    match unwrap_variant(v) {
        Variant::I32(n) => Some(*n),
        Variant::U32(n) => i32::try_from(*n).ok(),
        Variant::I16(n) => Some(i32::from(*n)),
        Variant::U16(n) => Some(i32::from(*n)),
        Variant::U8(n) => Some(i32::from(*n)),
        Variant::I64(n) => i32::try_from(*n).ok(),
        _ => None,
    }
}

pub(super) fn extract_string_variant_map<'a>(v: &'a Variant<'a>) -> HashMap<String, &'a Variant<'a>> {
    let mut out = HashMap::new();
    if let Variant::Dict(dict) = unwrap_variant(v) {
        for (k, val) in dict.iter().take(MAX_MENU_PROPS_ENTRIES) {
            if let Some(key_str) = variant_to_string(k) {
                out.insert(key_str, unwrap_variant(val));
            }
        }
    }
    out
}

/// Extract at most [`MAX_PIXMAP_CANDIDATES`] validated pixmaps without cloning the full variant.
///
/// Rejects oversized dimensions and oversized/malformed byte arrays before allocating so an
/// untrusted D-Bus peer cannot trigger an allocation bomb.
pub(super) fn extract_sni_pixmap_array(v: &OwnedVariant) -> Option<Vec<(i32, i32, Vec<u8>)>> {
    let Variant::Array(arr) = unwrap_variant(v) else {
        return None;
    };
    let mut out = Vec::new();
    for item in arr.inner().iter().take(MAX_PIXMAP_CANDIDATES) {
        let Variant::Structure(st) = unwrap_variant(item) else {
            continue;
        };
        let fields = st.fields();
        if fields.len() != 3 {
            continue;
        }
        let Some(w) = variant_to_i32(&fields[0]) else {
            continue;
        };
        let Some(h) = variant_to_i32(&fields[1]) else {
            continue;
        };
        let Some(needed) = checked_pixmap_byte_len(w, h) else {
            continue;
        };
        let Variant::Array(byte_arr) = unwrap_variant(&fields[2]) else {
            continue;
        };
        if byte_arr.len() < needed || byte_arr.len() > MAX_PIXMAP_BYTES {
            continue;
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(needed).is_err() {
            continue;
        }
        let mut ok = true;
        for b in byte_arr.inner().iter().take(needed) {
            if let Variant::U8(u) = unwrap_variant(b) {
                bytes.push(*u);
            } else {
                ok = false;
                break;
            }
        }
        if ok && bytes.len() == needed {
            out.push((w, h, bytes));
        }
    }
    Some(out)
}

pub(super) fn extract_sni_tooltip(v: &OwnedVariant) -> Option<SniToolTip> {
    // Standard SNI ToolTip signature: `(sa(iiay)ss)`
    if let Variant::Structure(st) = unwrap_variant(v) {
        let fields = st.fields();
        if fields.len() == 4 {
            let icon_name = variant_to_string(&fields[0])
                .map(|s| sanitize_sni_icon_name(&s))
                .unwrap_or_default();
            let title = variant_to_string(&fields[2])
                .map(|s| sanitize_single_line_text(&s, MAX_TRAY_TITLE_CHARS))
                .unwrap_or_default();
            let description = variant_to_string(&fields[3])
                .map(|s| sanitize_multiline_text(&s, MAX_TRAY_TOOLTIP_CHARS))
                .unwrap_or_default();
            if !title.is_empty() || !description.is_empty() || !icon_name.is_empty() {
                return Some(SniToolTip {
                    icon_name,
                    title,
                    description,
                });
            }
        }
    }
    // Non-standard plain string fallback
    if let Some(text) = variant_to_string(v) {
        let title = sanitize_single_line_text(&text, MAX_TRAY_TITLE_CHARS);
        if !title.is_empty() {
            return Some(SniToolTip {
                icon_name: String::new(),
                title,
                description: String::new(),
            });
        }
    }
    None
}

