//! Pure-Rust unit tests for `audio/pulse_client/` string safety and card bus classification.

use super::queries::classify_card_bus;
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
