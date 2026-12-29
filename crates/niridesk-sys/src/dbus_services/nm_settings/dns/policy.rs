//! Narrow read/modify/write of NM's DNS properties. Both wire formats are
//! checked when present. Never infer automatic DNS from a gateway or add a
//! missing family. Split routing and non-literal DNS transports require
//! their own editor, so even an automatic preset cannot silently erase them.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use zbus::{OwnedVariant, Variant};

use super::super::types_and_encode::{NmSettingsMap, encode_ipv4_dns_u32, encode_ipv6_dns_bytes};
use super::{DnsIssue, DnsPreset};

const LIMIT: usize = 16;
const FAMILIES: [&str; 2] = ["ipv4", "ipv6"];

#[derive(Clone, PartialEq, Eq)]
pub struct DnsFamily {
    automatic: bool,
    ignore_auto: bool,
    servers: Vec<IpAddr>,
}

impl DnsFamily {
    pub fn servers(&self) -> &[IpAddr] {
        &self.servers
    }
    pub fn uses_automatic(&self) -> bool {
        self.automatic && !self.ignore_auto
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DnsPolicy {
    families: [Option<DnsFamily>; 2],
}

fn text(value: &OwnedVariant) -> Result<&str, DnsIssue> {
    <&str>::try_from(value).map_err(|_| DnsIssue::Unknown)
}

fn copied(value: &OwnedVariant) -> Result<OwnedVariant, DnsIssue> {
    value.try_clone().map_err(|_| DnsIssue::Unknown)
}

fn modern(value: &OwnedVariant) -> Result<Vec<IpAddr>, DnsIssue> {
    let addresses = Vec::<String>::try_from(copied(value)?).map_err(|_| DnsIssue::Complex)?;
    if addresses.len() > LIMIT {
        return Err(DnsIssue::Complex);
    }
    addresses
        .iter()
        .map(|s| s.parse().map_err(|_| DnsIssue::Complex))
        .collect()
}

fn legacy(value: &OwnedVariant, v4: bool) -> Result<Vec<IpAddr>, DnsIssue> {
    if v4 {
        let bytes = Vec::<u32>::try_from(copied(value)?).map_err(|_| DnsIssue::Complex)?;
        if bytes.len() > LIMIT {
            return Err(DnsIssue::Complex);
        }
        Ok(bytes
            .into_iter()
            .map(|n| IpAddr::V4(Ipv4Addr::from(n.to_ne_bytes())))
            .collect())
    } else {
        let bytes = Vec::<Vec<u8>>::try_from(copied(value)?).map_err(|_| DnsIssue::Complex)?;
        if bytes.len() > LIMIT {
            return Err(DnsIssue::Complex);
        }
        bytes
            .into_iter()
            .map(|octets| {
                let raw: [u8; 16] = octets.try_into().map_err(|_| DnsIssue::Complex)?;
                Ok(IpAddr::V6(Ipv6Addr::from(raw)))
            })
            .collect()
    }
}

fn family(map: &NmSettingsMap, name: &str) -> Result<Option<DnsFamily>, DnsIssue> {
    let Some(section) = map.get(name) else {
        return Ok(None);
    };
    let v4 = name == "ipv4";
    let automatic = match section.get("method").map(text).transpose()? {
        Some("disabled" | "ignore") => return Ok(None),
        Some("auto") => true,
        Some("dhcp") if !v4 => true,
        Some("manual") => false,
        _ => return Err(DnsIssue::Complex),
    };
    // Search routes, resolver priorities and custom resolvers can suppress
    // DNS from other active VPNs. These are not ordinary public presets.
    for key in ["dns-search", "dns-options"] {
        if let Some(value) = section.get(key)
            && !Vec::<String>::try_from(copied(value)?).is_ok_and(|v| v.is_empty())
        {
            return Err(DnsIssue::Complex);
        }
    }
    if section
        .get("dns-priority")
        .is_some_and(|v| i32::try_from(v).ok() != Some(0))
    {
        return Err(DnsIssue::Complex);
    }
    let modern = section.get("dns-data").map(modern).transpose()?;
    let legacy = section
        .get("dns")
        .map(|value| legacy(value, v4))
        .transpose()?;
    if let (Some(current), Some(old)) = (&modern, &legacy)
        && current != old
    {
        return Err(DnsIssue::Complex);
    }
    let servers = modern.or(legacy).unwrap_or_default();
    if servers
        .iter()
        .any(|ip| ip.is_ipv4() != v4 || ip.is_unspecified() || ip.is_multicast())
    {
        return Err(DnsIssue::Complex);
    }
    let ignore_auto = section
        .get("ignore-auto-dns")
        .map(bool::try_from)
        .transpose()
        .map_err(|_| DnsIssue::Unknown)?
        .unwrap_or(false);
    Ok(Some(DnsFamily {
        automatic,
        ignore_auto,
        servers,
    }))
}

impl DnsPolicy {
    pub fn ipv4(&self) -> Option<&DnsFamily> {
        self.families[0].as_ref()
    }
    pub fn ipv6(&self) -> Option<&DnsFamily> {
        self.families[1].as_ref()
    }

    pub(super) fn read(map: &NmSettingsMap) -> Result<Self, DnsIssue> {
        let families = [family(map, "ipv4")?, family(map, "ipv6")?];
        if families.iter().all(Option::is_none) {
            return Err(DnsIssue::Unsupported);
        }
        Ok(Self { families })
    }

    pub(super) fn preset(&self, preset: DnsPreset) -> Result<Self, DnsIssue> {
        let mut next = self.clone();
        let restore_auto = preset == DnsPreset::AutomaticDhcp;
        for (family, values) in next
            .families
            .iter_mut()
            .zip([preset.ipv4_servers(), preset.ipv6_servers()])
        {
            let Some(family) = family else {
                continue;
            };
            if restore_auto && !family.automatic {
                return Err(DnsIssue::Manual);
            }
            family.servers = values
                .iter()
                .map(|s| s.parse().map_err(|_| DnsIssue::Unknown))
                .collect::<Result<_, _>>()?;
            family.ignore_auto = !restore_auto;
        }
        Ok(next)
    }

    /// Both the old and current public server encodings may be present.
    /// Preserve each existing representation. If the original has neither,
    /// use the plain address format accepted across the supported versions.
    pub(super) fn patch(&self, map: &mut NmSettingsMap) -> Result<(), DnsIssue> {
        let current = Self::read(map)?;
        for ((name, old), new) in FAMILIES
            .into_iter()
            .zip(&current.families)
            .zip(&self.families)
        {
            if old == new {
                continue;
            }
            let (Some(from), Some(to)) = (old, new) else {
                return Err(DnsIssue::Changed);
            };
            if from.automatic != to.automatic {
                return Err(DnsIssue::Changed);
            }
            let sec = map.get_mut(name).ok_or(DnsIssue::Changed)?;
            let strings: Vec<_> = to.servers.iter().map(ToString::to_string).collect();
            let addresses: Vec<_> = strings.iter().map(String::as_str).collect();
            let modern = sec.contains_key("dns-data");
            if !modern || sec.contains_key("dns") {
                let wire = if name == "ipv4" {
                    Variant::from(encode_ipv4_dns_u32(&addresses))
                } else {
                    Variant::from(encode_ipv6_dns_bytes(&addresses))
                };
                sec.insert(
                    "dns".into(),
                    wire.try_to_owned().map_err(|_| DnsIssue::Unknown)?,
                );
            }
            if modern {
                sec.insert(
                    "dns-data".into(),
                    Variant::from(strings)
                        .try_to_owned()
                        .map_err(|_| DnsIssue::Unknown)?,
                );
            }
            sec.insert("ignore-auto-dns".into(), OwnedVariant::from(to.ignore_auto));
        }
        if &Self::read(map)? != self {
            return Err(DnsIssue::Changed);
        }
        Ok(())
    }
}

/// Private round-trip comparison. Do not serialize a profile into logs or
/// publish it to the UI. Manager normalization of absent/default DNS fields
/// is allowed, but no unrelated section or property may silently disappear.
pub(super) fn untouched(left: &NmSettingsMap, right: &NmSettingsMap) -> bool {
    left.len() == right.len()
        && left.iter().all(|(section, a)| {
            let Some(b) = right.get(section) else {
                return false;
            };
            let managed = FAMILIES.contains(&section.as_str())
                && !matches!(
                    a.get("method").and_then(|v| text(v).ok()),
                    Some("disabled" | "ignore")
                );
            let editable = |key: &String| {
                managed && matches!(key.as_str(), "dns" | "dns-data" | "ignore-auto-dns")
            };
            a.iter()
                .all(|(key, value)| editable(key) || b.get(key) == Some(value))
                && b.keys().all(|key| editable(key) || a.contains_key(key))
        })
}
