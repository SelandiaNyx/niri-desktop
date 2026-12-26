//! Razer 90-byte read-only Feature Report framing, XOR CRC-8, bounded USB HID Report Descriptor
//! parser, retry transport state machine, and Bidi-safe device name sanitization.

use std::collections::BTreeMap;
use std::io;
use std::thread;
use std::time::Duration;

use crate::wireless_battery::types::{
    RAZER_CLASS_POWER, RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS,
    RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN, RAZER_STATUS_BUSY, RAZER_STATUS_OK,
    RAZER_TX_ID_CANDIDATES, WirelessChargingState, WirelessDeviceKind, infer_device_kind_from_text,
};

pub(super) const MAX_HID_REPORT_DESC_BYTES: usize = 4096;
pub(super) const MAX_HID_PUSH_STACK_DEPTH: usize = 32;
pub(super) const MAX_HID_DEVICE_NAME_CHARS: usize = 96;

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

/// Strip control and Unicode Bidi/invisible format chars, collapse whitespace runs, trim, and cap length.
pub(super) fn sanitize_hid_device_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        // Keep `is_control()` before `is_whitespace()` to match `hidpp_razer/tests.rs` ("RazerMouse V3").
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < MAX_HID_DEVICE_NAME_CHARS {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= MAX_HID_DEVICE_NAME_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Convert Razer's 0..=255 sensor byte from `0x07/0x80` to rounded `0..=100` percent.
pub const fn razer_raw_battery_to_percent(raw: u8) -> u8 {
    let pct = (raw as u16 * 100 + 127) / 255;
    if pct > 100 { 100 } else { pct as u8 }
}

/// Compute the Razer XOR CRC-8 checksum over bytes `2..88` of a 90-byte Razer Feature Report.
pub fn razer_report_crc8(report: &[u8; RAZER_REPORT_LEN]) -> u8 {
    report[2..88].iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Build a **strictly read-only** 90-byte Razer Power command (`0x07/0x80` or `0x07/0x84`).
///
/// Safety invariant: bit 7 of `command_id` MUST be set (`>= 0x80`) and only read opcodes
/// `RAZER_CMD_GET_BATTERY_LEVEL` (`0x80`) or `RAZER_CMD_GET_CHARGING_STATUS` (`0x84`) are valid.
pub fn build_razer_readonly_report(tx_id: u8, command_id: u8) -> [u8; RAZER_REPORT_LEN] {
    assert!(
        command_id == RAZER_CMD_GET_BATTERY_LEVEL || command_id == RAZER_CMD_GET_CHARGING_STATUS,
        "refusing non-read-only Razer HID opcode 0x{command_id:02x}"
    );
    let mut report = [0u8; RAZER_REPORT_LEN];
    report[0] = 0x00; // status = New Command
    report[1] = tx_id;
    report[2] = 0x00; // remaining_packets hi
    report[3] = 0x00; // remaining_packets lo
    report[4] = 0x00; // protocol_type
    report[5] = 0x02; // data_size
    report[6] = RAZER_CLASS_POWER;
    report[7] = command_id;
    report[88] = razer_report_crc8(&report);
    report[89] = 0x00;
    report
}

/// Return `true` if a raw USB HID 1.11 Report Descriptor contains a 90-byte Feature Report
/// (`720` Feature bits under a single Report ID, or explicit `95 5a b1` sequence).
///
/// Caps input at `MAX_HID_REPORT_DESC_BYTES` and Global Push nesting at `MAX_HID_PUSH_STACK_DEPTH`
/// to prevent malicious descriptor stack-exhaustion DoS.
pub fn has_razer_90b_feature_report(desc: &[u8]) -> bool {
    let desc = if desc.len() > MAX_HID_REPORT_DESC_BYTES {
        &desc[..MAX_HID_REPORT_DESC_BYTES]
    } else {
        desc
    };
    if desc.windows(3).any(|w| w == [0x95, 0x5a, 0xb1]) {
        return true;
    }

    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    let mut report_id: u8 = 0;
    let mut stack: Vec<(u32, u32, u8)> = Vec::new();
    let mut feature_bits_by_id: BTreeMap<u8, u32> = BTreeMap::new();

    let mut i = 0usize;
    while i < desc.len() {
        let prefix = desc[i];
        i += 1;
        if prefix == 0xFE {
            if i + 2 > desc.len() {
                break;
            }
            let data_size = desc[i] as usize;
            i += 2;
            if i + data_size > desc.len() {
                break;
            }
            i += data_size;
            continue;
        }

        let data_len = match prefix & 0x03 {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        if i + data_len > desc.len() {
            break;
        }
        let mut uval = 0u32;
        for (idx, &b) in desc[i..i + data_len].iter().enumerate() {
            uval |= u32::from(b) << (idx * 8);
        }
        i += data_len;

        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;
        match item_type {
            // Main Feature item (0xB0..=0xB3, typically 0xB1 or 0xB2)
            0 if item_tag == 0xB => {
                let bits = report_size.saturating_mul(report_count);
                let total = feature_bits_by_id.entry(report_id).or_default();
                *total = total.saturating_add(bits);
                if *total == (RAZER_REPORT_LEN as u32) * 8 {
                    return true;
                }
            }
            // Global items
            1 => match item_tag {
                0x7 => report_size = uval,
                0x8 => report_id = (uval & 0xFF) as u8,
                0x9 => report_count = uval,
                0xA => {
                    if stack.len() >= MAX_HID_PUSH_STACK_DEPTH {
                        break;
                    }
                    stack.push((report_size, report_count, report_id));
                }
                0xB => {
                    if let Some((rs, rc, rid)) = stack.pop() {
                        report_size = rs;
                        report_count = rc;
                        report_id = rid;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    feature_bits_by_id
        .values()
        .any(|&bits| bits == (RAZER_REPORT_LEN as u32) * 8)
}

pub(in crate::wireless_battery) trait RazerFeatureTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
}

fn query_razer_single_cmd<T: RazerFeatureTransport>(
    transport: &mut T,
    tx_id: u8,
    command_id: u8,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<[u8; RAZER_REPORT_LEN]>, io::Error> {
    let req_report = build_razer_readonly_report(tx_id, command_id);
    let mut tx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
    tx_buf[0] = 0x00;
    tx_buf[1..].copy_from_slice(&req_report);

    transport.send_feature(&tx_buf)?;
    if !cmd_wait.is_zero() {
        thread::sleep(cmd_wait);
    }

    // Initial get + up to `max_busy_retries` (4) retries while hardware reports `0x01` (Busy).
    for attempt in 0..=max_busy_retries {
        let mut rx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
        rx_buf[0] = 0x00;
        transport.get_feature(&mut rx_buf)?;
        let mut resp = [0u8; RAZER_REPORT_LEN];
        resp.copy_from_slice(&rx_buf[1..]);

        match resp[0] {
            RAZER_STATUS_OK => {
                // Verify CRC-8, argument payload length, and that the dongle actually answered
                // THIS `(tx_id, RAZER_CLASS_POWER, command_id)` request rather than returning a
                // stale buffer from the preceding command.
                if resp[88] != razer_report_crc8(&resp) || resp[5] < 2 {
                    return Ok(None);
                }
                if resp[1] != tx_id || resp[6] != RAZER_CLASS_POWER || resp[7] != command_id {
                    if attempt < max_busy_retries {
                        if !busy_retry_wait.is_zero() {
                            thread::sleep(busy_retry_wait);
                        }
                        continue;
                    }
                    return Ok(None);
                }
                return Ok(Some(resp));
            }
            RAZER_STATUS_BUSY if attempt < max_busy_retries => {
                if !busy_retry_wait.is_zero() {
                    thread::sleep(busy_retry_wait);
                }
            }
            _ => return Ok(None),
        }
    }

    Ok(None)
}

pub(in crate::wireless_battery) fn query_razer_battery_over_transport<T: RazerFeatureTransport>(
    transport: &mut T,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<(u8, WirelessChargingState)>, io::Error> {
    let mut matched: Option<(u8, u8)> = None;
    for tx_id in RAZER_TX_ID_CANDIDATES {
        if let Some(resp) = query_razer_single_cmd(
            transport,
            tx_id,
            RAZER_CMD_GET_BATTERY_LEVEL,
            cmd_wait,
            busy_retry_wait,
            max_busy_retries,
        )? {
            let pct = razer_raw_battery_to_percent(resp[9]); // arguments[1]
            matched = Some((tx_id, pct));
            break;
        }
    }

    let Some((winning_tx_id, percent)) = matched else {
        return Ok(None);
    };

    let charging_state = match query_razer_single_cmd(
        transport,
        winning_tx_id,
        RAZER_CMD_GET_CHARGING_STATUS,
        cmd_wait,
        busy_retry_wait,
        max_busy_retries,
    ) {
        Ok(Some(chg_resp)) => match chg_resp[9] {
            // OpenRazer `0x07/0x84` returns strictly `0x00` (discharging) or `0x01` (charging).
            // Reject any other byte defensively so corrupted/stale frames never show fake Charging.
            0 => WirelessChargingState::Discharging,
            1 => {
                if percent >= 100 {
                    WirelessChargingState::Full
                } else {
                    WirelessChargingState::Charging
                }
            }
            _ => WirelessChargingState::Unknown,
        },
        _ => WirelessChargingState::Unknown,
    };

    Ok(Some((percent, charging_state)))
}

pub(in crate::wireless_battery) fn infer_razer_kind(name: &str) -> WirelessDeviceKind {
    let inferred = infer_device_kind_from_text(name);
    if inferred == WirelessDeviceKind::Other {
        WirelessDeviceKind::Mouse
    } else {
        inferred
    }
}
