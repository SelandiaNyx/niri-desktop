//! USB HID 1.11 Report Descriptor parser.
//!
//! Decodes raw report descriptor bytes from `/sys/class/hidraw/*/device/report_descriptor`
//! or `HIDIOCGRDESC` into structured collections, usage pages, report IDs, and exact
//! payload/wire byte sizes — 100% read-only.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::RgbError;
use crate::hidraw::format_hex_bytes;

/// HID report transfer direction / type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidReportKind {
    Input,
    Output,
    Feature,
}

/// Top-level or nested HID collection entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidCollection {
    pub kind: String,
    pub usage_page: u16,
    pub usage_page_name: String,
    pub usage: u16,
}

/// Aggregated size and usage metadata for a single `(report_id, kind)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidReportSummary {
    pub report_id: u8,
    pub numbered: bool,
    pub kind: HidReportKind,
    pub bit_length: u32,
    pub payload_bytes: usize,
    /// Total buffer length expected by Linux `hidraw` `write()` / `HIDIOC*FEATURE`
    /// (always `1 + payload_bytes`, since byte 0 is the Report ID or `0x00` when unnumbered).
    pub hidraw_buffer_bytes: usize,
    pub usage_pages: Vec<u16>,
    pub usages: Vec<u16>,
}

/// Parsed summary of a raw HID report descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedReportDescriptor {
    pub raw_len: usize,
    pub raw_hex: String,
    pub uses_numbered_reports: bool,
    pub collections: Vec<HidCollection>,
    pub reports: Vec<HidReportSummary>,
}

impl ParsedReportDescriptor {
    /// Find a specific report summary by Report ID and kind.
    pub fn find_report(&self, report_id: u8, kind: HidReportKind) -> Option<&HidReportSummary> {
        self.reports
            .iter()
            .find(|r| r.report_id == report_id && r.kind == kind)
    }

    /// Return true if any collection or report uses the given vendor/standard usage page.
    pub fn has_usage_page(&self, page: u16) -> bool {
        self.collections.iter().any(|c| c.usage_page == page)
            || self
                .reports
                .iter()
                .any(|r| r.usage_pages.contains(&page))
    }

    /// Return true if this descriptor exposes a feature report of exact `payload_bytes`.
    pub fn has_feature_report_of_len(&self, payload_bytes: usize) -> bool {
        self.reports
            .iter()
            .any(|r| r.kind == HidReportKind::Feature && r.payload_bytes == payload_bytes)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct GlobalState {
    usage_page: u16,
    report_size: u32,
    report_count: u32,
    report_id: u8,
    has_report_id: bool,
    _logical_min: i32,
    _logical_max: i32,
}

#[derive(Debug, Default)]
struct LocalState {
    usages: Vec<u16>,
    usage_min: Option<u16>,
    usage_max: Option<u16>,
}

impl LocalState {
    fn clear(&mut self) {
        self.usages.clear();
        self.usage_min = None;
        self.usage_max = None;
    }

    fn primary_usage(&self) -> u16 {
        self.usages
            .first()
            .copied()
            .or(self.usage_min)
            .unwrap_or(0)
    }
}

#[derive(Default)]
struct ReportAccumulator {
    numbered: bool,
    bit_length: u32,
    usage_pages: Vec<u16>,
    usages: Vec<u16>,
}

/// Parse a raw USB HID 1.11 Report Descriptor byte stream.
pub fn parse_report_descriptor(raw: &[u8]) -> Result<ParsedReportDescriptor, RgbError> {
    let mut global = GlobalState::default();
    let mut stack: Vec<GlobalState> = Vec::new();
    let mut local = LocalState::default();

    let mut collections = Vec::new();
    let mut report_map: BTreeMap<(u8, HidReportKind), ReportAccumulator> = BTreeMap::new();
    let mut uses_numbered_reports = false;

    let mut i = 0usize;
    while i < raw.len() {
        let prefix = raw[i];
        i += 1;

        // Long item (USB HID 1.11 Section 6.2.2.3).
        if prefix == 0xFE {
            if i + 2 > raw.len() {
                return Err(RgbError::InvalidDescriptor(
                    "truncated HID long item header".into(),
                ));
            }
            let data_size = raw[i] as usize;
            i += 2; // bDataSize + bLongItemTag
            if i + data_size > raw.len() {
                return Err(RgbError::InvalidDescriptor(
                    "truncated HID long item payload".into(),
                ));
            }
            i += data_size;
            continue;
        }

        let size_code = prefix & 0x03;
        let data_len = match size_code {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        if i + data_len > raw.len() {
            return Err(RgbError::InvalidDescriptor(format!(
                "truncated HID short item at offset {}: need {} bytes, {} remain",
                i - 1,
                data_len,
                raw.len() - i
            )));
        }

        let item_data = &raw[i..i + data_len];
        i += data_len;

        let uval = decode_u32_le(item_data);
        let sval = decode_i32_le(item_data);
        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;

        match item_type {
            // Main items
            0 => {
                match item_tag {
                    0x8 | 0x9 | 0xB => {
                        let kind = match item_tag {
                            0x8 => HidReportKind::Input,
                            0x9 => HidReportKind::Output,
                            _ => HidReportKind::Feature,
                        };
                        let bits = global.report_size.saturating_mul(global.report_count);
                        let entry = report_map
                            .entry((global.report_id, kind))
                            .or_default();
                        entry.numbered |= global.has_report_id;
                        entry.bit_length = entry.bit_length.saturating_add(bits);
                        if !entry.usage_pages.contains(&global.usage_page) {
                            entry.usage_pages.push(global.usage_page);
                        }
                        for &u in &local.usages {
                            if !entry.usages.contains(&u) {
                                entry.usages.push(u);
                            }
                        }
                        if let Some(umin) = local.usage_min
                            && !entry.usages.contains(&umin)
                        {
                            entry.usages.push(umin);
                        }
                    }
                    0xA => {
                        collections.push(HidCollection {
                            kind: collection_kind_name(uval).to_string(),
                            usage_page: global.usage_page,
                            usage_page_name: usage_page_name(global.usage_page),
                            usage: local.primary_usage(),
                        });
                    }
                    0xC => {
                        // End Collection
                    }
                    _ => {}
                }
                // USB HID 1.11 Section 6.2.2.8: Local items apply only to the next Main item.
                local.clear();
            }
            // Global items
            1 => match item_tag {
                0x0 => global.usage_page = (uval & 0xFFFF) as u16,
                0x1 => global._logical_min = sval,
                0x2 => global._logical_max = sval,
                0x7 => global.report_size = uval,
                0x8 => {
                    global.report_id = (uval & 0xFF) as u8;
                    global.has_report_id = true;
                    uses_numbered_reports = true;
                }
                0x9 => global.report_count = uval,
                0xA => stack.push(global),
                0xB => {
                    if let Some(prev) = stack.pop() {
                        global = prev;
                    }
                }
                _ => {}
            },
            // Local items
            2 => match item_tag {
                0x0 => {
                    let usage = (uval & 0xFFFF) as u16;
                    local.usages.push(usage);
                }
                0x1 => local.usage_min = Some((uval & 0xFFFF) as u16),
                0x2 => local.usage_max = Some((uval & 0xFFFF) as u16),
                _ => {}
            },
            _ => {}
        }
    }

    let reports = report_map
        .into_iter()
        .map(|((report_id, kind), acc)| {
            let payload_bytes = acc.bit_length.div_ceil(8) as usize;
            HidReportSummary {
                report_id,
                numbered: acc.numbered,
                kind,
                bit_length: acc.bit_length,
                payload_bytes,
                hidraw_buffer_bytes: payload_bytes + 1,
                usage_pages: acc.usage_pages,
                usages: acc.usages,
            }
        })
        .collect();

    Ok(ParsedReportDescriptor {
        raw_len: raw.len(),
        raw_hex: format_hex_bytes(raw),
        uses_numbered_reports,
        collections,
        reports,
    })
}

fn decode_u32_le(bytes: &[u8]) -> u32 {
    let mut out = 0u32;
    for (idx, &b) in bytes.iter().enumerate() {
        out |= (b as u32) << (idx * 8);
    }
    out
}

fn decode_i32_le(bytes: &[u8]) -> i32 {
    match bytes.len() {
        0 => 0,
        1 => (bytes[0] as i8) as i32,
        2 => i16::from_le_bytes([bytes[0], bytes[1]]) as i32,
        4 => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        _ => decode_u32_le(bytes) as i32,
    }
}

fn collection_kind_name(code: u32) -> &'static str {
    match code {
        0x00 => "Physical",
        0x01 => "Application",
        0x02 => "Logical",
        0x03 => "Report",
        0x04 => "NamedArray",
        0x05 => "UsageSwitch",
        0x06 => "UsageModifier",
        _ => "VendorDefined",
    }
}

/// Human-readable USB HID Usage Page name.
pub fn usage_page_name(page: u16) -> String {
    match page {
        0x0001 => "Generic Desktop".into(),
        0x0007 => "Keyboard/Keypad".into(),
        0x0008 => "LEDs".into(),
        0x0009 => "Button".into(),
        0x000C => "Consumer".into(),
        0x0059 => "Lighting and Illumination".into(),
        0xFF00..=0xFFFF => format!("Vendor Defined (0x{page:04X})"),
        _ => format!("UsagePage(0x{page:04X})"),
    }
}
