//! RFC 8010/8011 IPP 2.0 binary wire codec and CUPS printer-name validation.
//!
//! - **What this file owns**:
//!   - IPP delimiter and value tag constants shared within `cups_printers`.
//!   - Strict CUPS printer name validation ([`validate_cups_printer_name`]).
//!   - Request encoder ([`encode_ipp_request`]) and bounded frame parser ([`parse_ipp_response`]).
//! - **Explicitly does NOT own**: Socket I/O, HTTP framing, or CUPS domain structs.
//! - **Safety invariants**: Rejects truncated headers/names/values cleanly with `Err(String)`;
//!   rejects leading `-`/`.`, empty names, `>127` bytes, and non-ASCII/special characters.

use std::collections::HashMap;

use crate::system_ops::SystemOpsError;

use super::{IppAttr, IppGroup, IppResponse};

pub(super) const MAX_IPP_RESPONSE_BYTES: usize = 128 * 1024;
const MAX_IPP_GROUPS: usize = 512;
const MAX_IPP_ATTRS_PER_GROUP: usize = 512;
const MAX_IPP_VALUES_PER_ATTR: usize = 256;
const MAX_IPP_NAME_BYTES: usize = 255;

// IPP delimiter & value tags
const TAG_OPERATION_ATTRS: u8 = 0x01;
pub(super) const TAG_JOB_ATTRS: u8 = 0x02;
const TAG_END_OF_ATTRS: u8 = 0x03;
pub(super) const TAG_PRINTER_ATTRS: u8 = 0x04;
const TAG_INTEGER: u8 = 0x21;
const TAG_BOOLEAN: u8 = 0x22;
const TAG_ENUM: u8 = 0x23;
const TAG_TEXT: u8 = 0x41;
const TAG_NAME: u8 = 0x42;
pub(super) const TAG_KEYWORD: u8 = 0x44;
pub(super) const TAG_URI: u8 = 0x45;
const TAG_CHARSET: u8 = 0x47;
const TAG_NAT_LANG: u8 = 0x48;

/// Strictly validate a CUPS printer name (`^[A-Za-z0-9_.-]{1,127}$`).
pub fn validate_cups_printer_name(name: &str) -> Result<&str, SystemOpsError> {
    let s = name.trim();
    if s.is_empty()
        || s.len() > 127
        || s.starts_with('-')
        || s.starts_with('.')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid CUPS printer name: {name:?}"
        )));
    }
    Ok(s)
}

/// Encode an IPP 2.0 binary request frame with standard charset/language preamble.
pub fn encode_ipp_request(op_id: u16, request_id: u32, attrs: &[IppAttr]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.push(2); // IPP major 2
    out.push(0); // IPP minor 0
    out.extend_from_slice(&op_id.to_be_bytes());
    out.extend_from_slice(&request_id.to_be_bytes());
    out.push(TAG_OPERATION_ATTRS);

    let preamble = [
        (TAG_CHARSET, "attributes-charset", b"utf-8".as_slice()),
        (TAG_NAT_LANG, "attributes-natural-language", b"en".as_slice()),
    ];
    for (tag, name, val) in preamble {
        out.push(tag);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(val.len() as u16).to_be_bytes());
        out.extend_from_slice(val);
    }
    for attr in attrs {
        let Ok(nlen) = u16::try_from(attr.name.len()) else {
            continue;
        };
        let Ok(vlen) = u16::try_from(attr.value.len()) else {
            continue;
        };
        out.push(attr.tag);
        out.extend_from_slice(&nlen.to_be_bytes());
        out.extend_from_slice(attr.name.as_bytes());
        out.extend_from_slice(&vlen.to_be_bytes());
        out.extend_from_slice(&attr.value);
    }
    out.push(TAG_END_OF_ATTRS);
    out
}

/// Parse an RFC 8010 binary IPP response frame into attribute groups.
pub fn parse_ipp_response(body: &[u8]) -> Result<IppResponse, String> {
    if body.len() > MAX_IPP_RESPONSE_BYTES {
        return Err("IPP response exceeds 128 KiB limit".into());
    }
    if body.len() < 9 {
        return Err("truncated IPP response header".into());
    }
    if !(1..=2).contains(&body[0]) {
        return Err("unsupported IPP major version".into());
    }
    let status_code = u16::from_be_bytes([body[2], body[3]]);
    let request_id = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    let mut pos: usize = 8;
    let mut groups: Vec<IppGroup> = Vec::new();
    let mut cur_group: Option<IppGroup> = None;
    let mut last_name = String::new();
    let mut saw_end_tag = false;

    while pos < body.len() {
        let tag = body[pos];
        pos += 1;
        if tag == TAG_END_OF_ATTRS {
            if let Some(g) = cur_group.take() {
                groups.push(g);
            }
            saw_end_tag = true;
            break;
        }
        if tag == 0x00 {
            return Err("invalid IPP delimiter tag 0x00".into());
        }
        if tag <= 0x0F {
            if let Some(g) = cur_group.take() {
                groups.push(g);
            }
            if groups.len() >= MAX_IPP_GROUPS {
                return Err("IPP response exceeded group limit".into());
            }
            cur_group = Some((tag, HashMap::new()));
            last_name.clear();
            continue;
        }
        if body.len() - pos < 2 {
            return Err("truncated IPP attribute name length".into());
        }
        let nlen = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
        pos += 2;
        if nlen > MAX_IPP_NAME_BYTES {
            return Err("IPP attribute name exceeds length limit".into());
        }
        if body.len() - pos < nlen || body.len() - pos - nlen < 2 {
            return Err("truncated IPP attribute name".into());
        }
        let name = if nlen > 0 {
            let s = String::from_utf8_lossy(&body[pos..pos + nlen]).into_owned();
            last_name = s.clone();
            s
        } else {
            last_name.clone()
        };
        pos += nlen;
        let vlen = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
        pos += 2;
        if body.len() - pos < vlen {
            return Err("truncated IPP attribute value".into());
        }
        let val_slice = &body[pos..pos + vlen];
        pos += vlen;
        if let Some((_, ref mut map)) = cur_group
            && !name.is_empty()
        {
            if let Some(vals) = map.get_mut(&name) {
                if vals.len() >= MAX_IPP_VALUES_PER_ATTR {
                    return Err("IPP attribute exceeded value count limit".into());
                }
                vals.push(val_slice.to_vec());
            } else {
                if map.len() >= MAX_IPP_ATTRS_PER_GROUP {
                    return Err("IPP group exceeded attribute count limit".into());
                }
                map.insert(name, vec![val_slice.to_vec()]);
            }
        }
    }
    if !saw_end_tag {
        return Err("missing IPP end-of-attributes tag".into());
    }
    Ok(IppResponse {
        status_code,
        request_id,
        groups,
    })
}

// Keep unused IPP tag constants checked for future extensions without warnings.
const _: &[u8] = &[TAG_INTEGER, TAG_BOOLEAN, TAG_ENUM, TAG_TEXT, TAG_NAME];
