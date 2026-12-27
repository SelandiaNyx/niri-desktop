//! Unit and security tests for `niridesk_sys::audio_guard`.
//!
//! Shared fixtures and temporary-directory helpers live here; test cases are split into:
//! - `quantum_and_usb`: proportional headroom scaling, `pw-dump` parsing, and `pw-top` XRUN snapshots.
//! - `wine_and_rollback`: SPA-JSON rendering, Wine/Pulse floor contract, and symlink-safe atomic lifecycle.

mod quantum_and_usb;
mod wine_and_rollback;

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::{UsbAudioSinkGuardInfo, compute_usb_headroom_for_rate};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn sample_sink(node_name: &str, rate_hz: u32, headroom: u32, period: u32) -> UsbAudioSinkGuardInfo {
    let (rec_headroom, rec_period) = compute_usb_headroom_for_rate(rate_hz).unwrap_or((1024, 512));
    UsbAudioSinkGuardInfo {
        node_name: node_name.to_string(),
        display_name: "Test USB DAC".to_string(),
        hardware_rate_hz: rate_hz,
        current_headroom: headroom,
        current_period_size: period,
        recommended_headroom: rec_headroom,
        recommended_period_size: rec_period,
        xrun_errors: 0,
    }
}

fn has_tmp_siblings(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains(".niridesk-tmp-"))
}

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-audio-guard-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    tmp
}

fn usb_node(props: serde_json::Value, params: serde_json::Value) -> serde_json::Value {
    json!({ "type": "PipeWire:Interface:Node", "info": { "props": props, "params": params } })
}
