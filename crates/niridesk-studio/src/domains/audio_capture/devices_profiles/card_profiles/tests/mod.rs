//! Unit test harness for `card_profiles`: shared fixtures, Bidi/invisible test corpus,
//! and single-language copy assertion helpers split across focused submodules.
//!
//! - **Owns**: Shared test builders and child test module declarations for
//!   `card_profiles/labels_sanitize.rs`.
//! - **Does NOT own**: Parent single-language badge/profile label tests (`devices_profiles/tests.rs`)
//!   or GTK widget realization tests (`card_row.rs`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind, SinkInfo, SourceInfo,
};

use std::cell::Cell;

use crate::domains::BadgeKind;

mod codecs_and_labels;
mod selection_and_edges;
mod widgets;

type ProfileLabelResult = (String, bool);
type BadgeResult = (BadgeKind, String);
type GenCounter = Cell<u64>;

/// Canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_profile(
    name: &str,
    description: &str,
    bluetooth_codec: Option<BluetoothCodecKind>,
    active: bool,
) -> AudioCardProfileInfo {
    AudioCardProfileInfo {
        name: name.to_string(),
        description: description.to_string(),
        sinks: 1,
        sources: 0,
        priority: 100,
        available: true,
        active,
        bluetooth_codec,
    }
}

fn make_card(
    name: &str,
    description: &str,
    bus: AudioCardBus,
    active_profile: Option<&str>,
    bluetooth_address: Option<&str>,
    profiles: Vec<AudioCardProfileInfo>,
) -> AudioCardInfo {
    AudioCardInfo {
        index: 7,
        name: name.to_string(),
        description: description.to_string(),
        driver: "alsa".to_string(),
        bus,
        bus_raw: None,
        icon_name: None,
        active_profile: active_profile.map(str::to_string),
        bluetooth_address: bluetooth_address.map(str::to_string),
        profiles,
    }
}

fn make_sink(index: u32, name: &str) -> SinkInfo {
    SinkInfo {
        index,
        name: name.to_string(),
        description: format!("Sink {index}"),
        volume_percent: 65,
        muted: false,
        is_default: index == 1,
        icon_name: None,
        active_port: None,
        state: "RUNNING".to_string(),
    }
}

fn make_source(index: u32, name: &str, is_monitor: bool) -> SourceInfo {
    SourceInfo {
        index,
        name: name.to_string(),
        description: format!("Source {index}"),
        volume_percent: 80,
        muted: false,
        is_default: !is_monitor,
        is_monitor,
        icon_name: None,
    }
}

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "copy purity violation for {loc:?}: {text:?}"
    );
}
