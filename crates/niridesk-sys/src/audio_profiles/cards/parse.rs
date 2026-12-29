//! Parser, bus classifier, and deterministic sorter for `pactl -f json list cards` output.
//!
//! Pure data transformation with zero I/O or daemon access; does NOT perform native `libpulse`
//! calls ([`super::probe`]) or identifier validation ([`super::validate`]).

use serde_json::Value;

use crate::audio::AudioError;

use super::types::{AudioCardBus, AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind};

pub(super) fn parse_bool_or_availability(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_u64().is_some_and(|v| v != 0),
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "available" | "1"
        ),
        _ => true,
    }
}

pub(super) fn json_u32(val: Option<&Value>) -> u32 {
    match val {
        Some(Value::Number(n)) => n.as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn classify_card_bus(
    card_name: &str,
    driver: &str,
    props: Option<&serde_json::Map<String, Value>>,
    profiles: &[AudioCardProfileInfo],
) -> (AudioCardBus, Option<String>) {
    let bus_raw = props
        .and_then(|p| p.get("device.bus"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let dev_api = props
        .and_then(|p| p.get("device.api"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let driver_low = driver.to_ascii_lowercase();
    let name_low = card_name.to_ascii_lowercase();
    let bus_low = bus_raw.as_deref().unwrap_or("").to_ascii_lowercase();

    if driver_low.contains("bluez")
        || dev_api.contains("bluez")
        || bus_low == "bluetooth"
        || name_low.starts_with("bluez_card.")
    {
        return (AudioCardBus::Bluetooth, bus_raw);
    }

    if bus_low == "usb" || name_low.starts_with("alsa_card.usb-") {
        return (AudioCardBus::Usb, bus_raw);
    }

    let has_hdmi_profile = profiles
        .iter()
        .any(|p| p.name.to_ascii_lowercase().contains("hdmi"));
    let has_analog_profile = profiles
        .iter()
        .any(|p| p.name.to_ascii_lowercase().contains("analog"));
    let mixer_is_hdmi = props
        .and_then(|p| p.get("alsa.mixer_name"))
        .and_then(Value::as_str)
        .is_some_and(|m| m.to_ascii_lowercase().contains("hdmi"));

    if (bus_low == "pci" || name_low.starts_with("alsa_card.pci-"))
        && ((has_hdmi_profile && !has_analog_profile) || (mixer_is_hdmi && !has_analog_profile))
    {
        return (AudioCardBus::HdmiDisplayPort, bus_raw);
    }

    if bus_low == "pci" || name_low.starts_with("alsa_card.pci-") {
        return (AudioCardBus::Pci, bus_raw);
    }

    if has_hdmi_profile && !has_analog_profile {
        return (AudioCardBus::HdmiDisplayPort, bus_raw);
    }

    (AudioCardBus::Other, bus_raw)
}

/// Parse `pactl -f json list cards` JSON output into structured [`AudioCardInfo`] records.
pub fn parse_pactl_cards_json(raw_json: &str) -> Result<Vec<AudioCardInfo>, AudioError> {
    let val: Value = serde_json::from_str(raw_json)?;
    let Some(arr) = val.as_array() else {
        return Err(AudioError::CommandFailed(
            "pactl cards JSON root is not an array".to_string(),
        ));
    };

    let mut cards = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };

        let index = json_u32(item.get("index"));
        let driver = item
            .get("driver")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pipewire")
            .to_string();
        let props = item.get("properties").and_then(Value::as_object);

        let description = props
            .and_then(|p| {
                [
                    "device.description",
                    "device.product.name",
                    "device.nick",
                    "alsa.card_name",
                ]
                .into_iter()
                .find_map(|key| {
                    p.get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
            })
            .unwrap_or(&name)
            .to_string();

        let icon_name = props
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let active_profile = item
            .get("active_profile")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let mut profiles = Vec::new();
        if let Some(prof_map) = item.get("profiles").and_then(Value::as_object) {
            for (prof_name, prof_val) in prof_map {
                let p_name = prof_name.trim();
                if p_name.is_empty() {
                    continue;
                }
                let p_desc = prof_val
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(p_name)
                    .to_string();
                let sinks = json_u32(prof_val.get("sinks"));
                let sources = json_u32(prof_val.get("sources"));
                let priority = json_u32(prof_val.get("priority"));
                let available = parse_bool_or_availability(prof_val.get("available"));
                let active = active_profile.as_deref() == Some(p_name);

                profiles.push(AudioCardProfileInfo {
                    name: p_name.to_string(),
                    description: p_desc,
                    sinks,
                    sources,
                    priority,
                    available,
                    active,
                    bluetooth_codec: None,
                });
            }
        }

        // Deterministic sort: available first, `"off"` last, higher priority first, then name.
        profiles.sort_by(|a, b| {
            let a_off = a.name == "off";
            let b_off = b.name == "off";
            b.available
                .cmp(&a.available)
                .then_with(|| a_off.cmp(&b_off))
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| a.name.cmp(&b.name))
        });

        let (bus, bus_raw) = classify_card_bus(&name, &driver, props, &profiles);
        if bus == AudioCardBus::Bluetooth {
            for profile in &mut profiles {
                profile.bluetooth_codec = BluetoothCodecKind::from_profile_name(&profile.name);
            }
        }

        // Only Bluetooth cards carry a BlueZ address; ALSA cards populate `device.string`
        // with strings like `front:CARD=PCH` that also contain ':' and exceed 11 bytes.
        let bluetooth_address = if bus == AudioCardBus::Bluetooth {
            props
                .and_then(|p| {
                    ["api.bluez5.address", "device.string"]
                        .into_iter()
                        .find_map(|key| {
                            p.get(key)
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| s.contains(':') && s.len() >= 11)
                        })
                })
                .map(ToOwned::to_owned)
        } else {
            None
        };

        cards.push(AudioCardInfo {
            index,
            name,
            description,
            driver,
            bus,
            bus_raw,
            icon_name,
            active_profile,
            bluetooth_address,
            profiles,
        });
    }

    // Put Bluetooth and USB external audio cards ahead of internal PCI/HDMI cards, then by index.
    cards.sort_by(|a, b| {
        fn bus_rank(bus: AudioCardBus) -> u8 {
            match bus {
                AudioCardBus::Bluetooth => 0,
                AudioCardBus::Usb => 1,
                AudioCardBus::Pci => 2,
                AudioCardBus::HdmiDisplayPort => 3,
                AudioCardBus::Other => 4,
            }
        }
        bus_rank(a.bus)
            .cmp(&bus_rank(b.bus))
            .then_with(|| a.index.cmp(&b.index))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(cards)
}
