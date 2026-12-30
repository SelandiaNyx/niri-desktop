//! Parse one BlueZ ObjectManager reply. Device1.Adapter and the object's
//! parent path must agree. Isolate malformed groups and never collapse
//! equal addresses or names across adapters. Discard arbitrary payloads.

use super::super::{sanitize_display_text, variant_as_bool, variant_as_u8, variant_as_u32};
use super::*;
use std::collections::{BTreeMap, HashMap};
use zbus::{OwnedObjectPath, OwnedVariant};

pub(super) const ADAPTER: &str = "org.bluez.Adapter1";
pub(super) const DEVICE: &str = "org.bluez.Device1";
pub(super) type Objects = HashMap<OwnedObjectPath, HashMap<String, Fields>>;
type Fields = HashMap<String, OwnedVariant>;

const MAX_OBJECTS: usize = 2048;
const MAX_ADAPTERS: usize = 64;
const MAX_DEVICES: usize = 256;

fn text<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    <&str>::try_from(fields.get(key)?).ok()
}

fn label(fields: &Fields, fallback: &str) -> String {
    ["Alias", "Name"]
        .into_iter()
        .filter_map(|key| text(fields, key))
        .map(|raw| sanitize_display_text(raw, 128))
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn address(value: &str, sep: char) -> bool {
    value.len() == 17
        && value
            .split(sep)
            .all(|v| v.len() == 2 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        && value.bytes().any(|c| c != b'0' && c.is_ascii_hexdigit())
        && value
            .bytes()
            .any(|c| !c.eq_ignore_ascii_case(&b'f') && c.is_ascii_hexdigit())
}

fn identity(fields: &Fields) -> Option<(String, String)> {
    let mac = text(fields, "Address")?;
    let kind = text(fields, "AddressType")?;
    if !address(mac, ':') || !matches!(kind, "public" | "random") {
        return None;
    }
    Some((mac.to_ascii_uppercase(), kind.into()))
}

fn adapter(path: &str, fields: &Fields, authority: &Authority) -> Option<Group> {
    let n = path.strip_prefix("/org/bluez/hci")?;
    if !is_valid_bluez_path(path) || n.is_empty() || !n.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (address, address_type) = identity(fields)?;
    Some(Group {
        authority: authority.clone(),
        info: BluetoothAdapterInfo {
            object_path: path.into(),
            alias: label(fields, &address),
            address,
            powered: variant_as_bool(fields.get("Powered")?)?,
            discovering: variant_as_bool(fields.get("Discovering")?)?,
        },
        address_type,
        devices: Vec::new(),
        incomplete: false,
    })
}

/// Never decide a disconnect from a localized label. Treat HID service
/// UUIDs, Input1, the peripheral class and HID appearance as vetoes even
/// on composite audio devices. Unknown devices are protected as well.
fn classify(fields: &Fields, input: bool, icon: &str) -> Kind {
    let class = fields
        .get("Class")
        .and_then(variant_as_u32)
        .map(|x| (x >> 8) & 31);
    let appearance = fields.get("Appearance").and_then(|v| u16::try_from(v).ok());
    if input
        || icon.starts_with("input-")
        || class == Some(5)
        || appearance.is_some_and(|code| code >> 6 == 15)
    {
        return Kind::Input;
    }
    if fields.contains_key("Class") && class.is_none()
        || fields.contains_key("Appearance") && appearance.is_none()
        || fields.contains_key("Icon") && text(fields, "Icon") != Some(icon)
    {
        return Kind::Unknown;
    }
    let Some(ids) = fields
        .get("UUIDs")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .filter(|ids| ids.len() <= 256)
    else {
        return Kind::Unknown;
    };
    let assigned = |short: &str| {
        let uuid = format!("0000{short}-0000-1000-8000-00805f9b34fb");
        ids.iter().any(|v| v.eq_ignore_ascii_case(&uuid))
    };
    if assigned("1124") || assigned("1812") {
        return Kind::Input;
    }
    if fields.get("ServicesResolved").and_then(variant_as_bool) != Some(true)
        || ids.is_empty()
        || ids.iter().any(|v| {
            v.len() != 36
                || v.bytes().enumerate().any(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        c != b'-'
                    } else {
                        !c.is_ascii_hexdigit()
                    }
                })
        })
    {
        return Kind::Unknown;
    }
    // Positive audio/headset evidence, not simply the absence of Input1.
    if ["1108", "110a", "110b", "111e", "111f", "184e"]
        .into_iter()
        .any(assigned)
    {
        Kind::Other
    } else {
        Kind::Unknown
    }
}

fn device(path: &str, all: &HashMap<String, Fields>, fields: &Fields) -> Option<Device> {
    let (address, address_type) = identity(fields)?;
    let name = label(fields, &address);
    let icon = text(fields, "Icon")
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 96
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .unwrap_or("network-bluetooth-symbolic");
    let battery_percent = all
        .get("org.bluez.Battery1")
        .and_then(|v| v.get("Percentage"))
        .and_then(variant_as_u8)
        .filter(|&p| p <= 100);
    let info = BluetoothDeviceInfo {
        object_path: path.to_owned(),
        address,
        name,
        icon: icon.into(),
        paired: variant_as_bool(fields.get("Paired")?)?,
        trusted: variant_as_bool(fields.get("Trusted")?)?,
        connected: variant_as_bool(fields.get("Connected")?)?,
        battery_percent,
    };
    let bonded = fields.get("Bonded").map(bool::try_from).transpose().ok()?;
    Some(Device {
        info,
        address_type,
        kind: classify(fields, all.contains_key("org.bluez.Input1"), icon),
        blocked: variant_as_bool(fields.get("Blocked")?)?,
        bonded,
        signal: fields
            .get("RSSI")
            .and_then(|v| i16::try_from(v).ok())
            .filter(|level| (-127..=20).contains(level)),
        observed: None,
    })
}

pub(super) fn parse(objects: Objects, authority: Authority) -> Result<Catalog, Issue> {
    if objects.len() > MAX_OBJECTS {
        return Err(Issue::Incomplete);
    }
    let mut groups = BTreeMap::new();
    let mut incomplete = false;
    for (path, all) in &objects {
        let Some(fields) = all.get(ADAPTER) else {
            continue;
        };
        if let Some(group) = adapter(path.as_str(), fields, &authority) {
            if groups.len() >= MAX_ADAPTERS {
                return Err(Issue::Incomplete);
            }
            groups.insert(path.to_string(), group);
        } else {
            incomplete = true;
        }
    }
    let mut count = 0;
    for (path, all) in &objects {
        let Some(fields) = all.get(DEVICE) else {
            continue;
        };
        count += 1;
        if count > MAX_DEVICES {
            return Err(Issue::Incomplete);
        }
        let parent = path.as_str().rsplit_once('/').map(|(base, _)| base);
        let ancestor = path
            .as_str()
            .strip_prefix("/org/bluez/")
            .and_then(|relative| relative.split_once('/'))
            .map(|(name, _)| format!("/org/bluez/{name}"));
        let owner = fields
            .get("Adapter")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| OwnedObjectPath::try_from(v).ok());
        let claimed = owner.as_ref().map(|v| v.as_str());
        // An LE privacy address may change after pairing. Validate the
        // path and address independently and bind both, never reconstruct
        // an object path from the address string.
        if parent != claimed
            || !is_valid_bluez_path(path.as_str())
            || !path
                .as_str()
                .rsplit_once("/dev_")
                .is_some_and(|(_, tail)| address(tail, '_'))
        {
            for group in [parent, claimed, ancestor.as_deref()].into_iter().flatten() {
                if let Some(g) = groups.get_mut(group) {
                    g.incomplete = true;
                }
            }
            incomplete = true;
            continue;
        }
        let Some(group) = parent.and_then(|p| groups.get_mut(p)) else {
            incomplete = true;
            continue;
        };
        let Some(peer) = device(path.as_str(), all, fields) else {
            group.incomplete = true;
            incomplete = true;
            continue;
        };
        if group
            .devices
            .iter()
            .any(|other| other.info.address == peer.info.address)
            || (!group.info.powered && peer.info.connected)
        {
            group.incomplete = true;
            incomplete = true;
        }
        group.devices.push(peer);
    }
    let adapters = groups
        .into_values()
        .map(|mut group| {
            group.devices.sort_by(|a, b| {
                b.info
                    .connected
                    .cmp(&a.info.connected)
                    .then_with(|| b.info.paired.cmp(&a.info.paired))
                    .then_with(|| a.info.name.cmp(&b.info.name))
                    .then_with(|| a.info.object_path.cmp(&b.info.object_path))
            });
            Adapter(Arc::new(group))
        })
        .collect();
    Ok(Catalog {
        adapters,
        incomplete,
    })
}

impl Catalog {
    pub(super) fn snapshot(&self) -> BluetoothSnapshot {
        let adapters = self.adapters.iter().map(|a| a.info().clone()).collect();
        let mut devices: Vec<_> = self
            .adapters
            .iter()
            .flat_map(|a| a.devices())
            .filter(|d| d.info.paired || d.info.connected)
            .map(|d| d.info.clone())
            .collect();
        devices.sort_by_key(|d| !d.connected);
        BluetoothSnapshot {
            adapters,
            devices,
            incomplete: self.incomplete,
        }
    }
}
