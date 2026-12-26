//! Pure-Rust unit tests for `audio/pulse_client/` string safety and card bus classification.

use super::queries::classify_card_bus;
use super::sanitize::{MAX_AUDIO_DESC_CHARS, sanitize_audio_text};
use super::session::cstring_checked;
use crate::audio_profiles::AudioCardBus;

#[test]
fn cstring_checked_accepts_valid_strings_and_rejects_interior_nul() {
    assert_eq!(
        cstring_checked("alsa_output.pci", "sink_name")
            .unwrap()
            .to_str()
            .unwrap(),
        "alsa_output.pci"
    );
    assert!(cstring_checked("bad\0sink", "sink_name").is_err());
}

#[test]
fn classify_card_bus_handles_bluetooth_usb_hdmi_pci_and_other() {
    assert_eq!(
        classify_card_bus("bluez_card.AA_BB", "", "Headset"),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "bluetooth", "Audio"),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("alsa_card.usb-dac", "usb", "DAC"),
        AudioCardBus::Usb
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-0", "pci", "GA104 High Definition HDMI Audio"),
        AudioCardBus::HdmiDisplayPort
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-1", "pci", "Built-in Audio"),
        AudioCardBus::Pci
    );
    assert_eq!(
        classify_card_bus("virtual_card", "platform", "Dummy"),
        AudioCardBus::Other
    );
}

#[test]
fn sanitize_audio_text_strips_all_17_bidi_chars_controls_and_bounds_length() {
    let all_bidi = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let dirty = format!(
        "  {}Head\t\n{}sets\x07\x1B\r   (USB)  ",
        all_bidi.iter().collect::<String>(),
        '\u{202E}'
    );
    assert_eq!(
        sanitize_audio_text(&dirty, MAX_AUDIO_DESC_CHARS).as_deref(),
        Some("Head sets (USB)")
    );
    assert_eq!(
        sanitize_audio_text(&all_bidi.iter().collect::<String>(), 64),
        None
    );
    assert_eq!(sanitize_audio_text("  \t\x07\n ", 64), None);
    assert_eq!(sanitize_audio_text("abc", 0), None);
    assert_eq!(sanitize_audio_text("ab cd", 3).as_deref(), Some("ab"));
    assert_eq!(
        sanitize_audio_text(&"🎵".repeat(20), 5).as_deref(),
        Some("🎵🎵🎵🎵🎵")
    );
}
