//! Inspect NM's GetSettings dictionary on a worker. The only saved edit
//! is connection.autoconnect. Never fetch secret-agent values, echo any
//! unexpected secret, or retain a profile dictionary in review history.
//! VPN plugins use secondaries on the base profile, not autoconnect.

use super::super::types_and_encode::{NmSettingsMap, nm_active_state_slug, validate_nm_uuid};
use super::model::{Identity, Network, valid_name};
use super::{Issue, Profile, account};
use crate::net_advanced::NmSavedConnection;
use std::{collections::HashMap, sync::Arc};
use zbus::OwnedVariant;

pub(super) type Rights = HashMap<String, String>;
type Fields = HashMap<String, OwnedVariant>;

pub(super) struct Access {
    pub actor: Option<String>,
    pub rights: Rights,
    pub supported: bool,
}

fn secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    !key.ends_with("-flags")
        && (key.contains("password")
            || key.contains("secret")
            || key.starts_with("wep-key") && key != "wep-key-type"
            || matches!(
                key.as_str(),
                "psk" | "pin" | "private-key" | "preshared-key" | "leap-password"
            ))
}

pub(super) fn safe_keys(map: &NmSettingsMap) -> bool {
    if map.is_empty() || map.len() > 48 {
        return false;
    }
    for (name, section) in map {
        if section.len() > 512 || section.keys().any(|key| secret(key)) {
            return false;
        }
        if name == "wireguard"
            && let Some(value) = section.get("peers")
        {
            let Some(peers) = value
                .try_clone()
                .ok()
                .and_then(|v| Vec::<Fields>::try_from(v).ok())
            else {
                return false;
            };
            if peers.len() > 256
                || peers.iter().any(|peer| {
                    peer.len() > 32
                        || peer.keys().any(|key| secret(key))
                        || !peer.contains_key("public-key")
                })
            {
                return false;
            }
        }
    }
    true
}

fn text<'a>(fields: &'a Fields, key: &str) -> Result<Option<&'a str>, Issue> {
    fields
        .get(key)
        .map(|v| <&str>::try_from(v).map_err(|_| Issue::Incomplete))
        .transpose()
}

fn simple(meta: &Fields) -> bool {
    // Editing a controller port or a base profile with secondaries can
    // bring up a different link, even if our edit touches only one field.
    if ["controller", "master", "port-type", "slave-type"]
        .iter()
        .any(|key| meta.contains_key(*key))
        || meta
            .get("multi-connect")
            .is_some_and(|v| !matches!(i32::try_from(v), Ok(0 | 1)))
    {
        return false;
    }
    meta.get("secondaries").is_none_or(|v| {
        v.try_clone()
            .ok()
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .is_some_and(|x| x.is_empty())
    })
}

fn access_policy(map: &NmSettingsMap, kind: &str) -> Option<Issue> {
    if !matches!(
        kind,
        "802-11-wireless" | "802-3-ethernet" | "wireguard" | "vpn"
    ) || !map.contains_key(kind)
        || map.contains_key("802-1x")
        || !super::physical::unshared_ip(map)
        || map
            .get("802-11-wireless")
            .is_some_and(|wifi| !matches!(text(wifi, "mode"), Ok(None | Some("infrastructure"))))
        || map.get("connection").is_none_or(|meta| !simple(meta))
        || !safe_keys(map)
        || ["vpn", "wireguard", "802-11-wireless", "802-3-ethernet"]
            .iter()
            .any(|ty| *ty != kind && map.contains_key(*ty))
    {
        return Some(Issue::Complex);
    }
    if kind == "vpn"
        && !map
            .get("vpn")
            .and_then(|v| text(v, "service-type").ok().flatten())
            .is_some_and(|name| {
                name.starts_with("org.freedesktop.NetworkManager.")
                    && name.len() <= 255
                    && name.split('.').all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                    })
            })
    {
        return Some(Issue::Complex);
    }
    None
}

pub(super) fn from_settings(
    mut identity: Identity,
    network: Arc<Network>,
    access: &Access,
    transient: bool,
    map: &NmSettingsMap,
) -> Result<Profile, Issue> {
    let meta = map.get("connection").ok_or(Issue::Incomplete)?;
    let required = |key| {
        text(meta, key)?
            .filter(|s| valid_name(s))
            .ok_or(Issue::Incomplete)
    };
    let name = required("id")?;
    let uuid = required("uuid")?;
    validate_nm_uuid(uuid).map_err(|_| Issue::Incomplete)?;
    let kind = required("type")?;
    let active = network.activity(&identity.profile, uuid)?;
    if active.is_some_and(|a| a.kind != kind || a.name != name) {
        return Err(Issue::Changed);
    }
    // The D-Bus default is true. NM commonly omits a true setting after
    // normalizing a profile. An invalid variant must never become true.
    let autoconnect = meta
        .get("autoconnect")
        .map(bool::try_from)
        .transpose()
        .map_err(|_| Issue::Incomplete)?
        .unwrap_or(true);
    identity.interface = text(meta, "interface-name")?.map(str::to_owned);
    let summary = NmSavedConnection {
        name: name.into(),
        uuid: uuid.into(),
        conn_type: kind.into(),
        autoconnect,
        device: active.and_then(|a| a.device_name(&network)),
        state: active.map(|a| nm_active_state_slug(a.state).into()),
        is_active: active.is_some_and(|a| a.state == 2),
        is_vpn_or_tunnel: matches!(kind, "vpn" | "wireguard"),
    };
    let shared = account::shared(access, map)?;
    let blocked = if !account::identified(access) {
        Some(Issue::Session)
    } else if !access.supported || identity.version == 0 {
        Some(Issue::Unsupported)
    } else if transient {
        Some(Issue::Unsaved)
    } else {
        access_policy(map, kind)
    };
    let automatic = if kind == "vpn" {
        Some(Issue::VpnPolicy)
    } else if !account::can_modify(access, map) {
        Some(Issue::Permission)
    } else {
        None
    };
    // Activation has no version-id argument or post-authorization callback.
    // Never hold an unverified target through a delayed consent prompt.
    let runtime = if !summary.is_vpn_or_tunnel && !super::physical::simple(map, kind) {
        Some(Issue::Complex)
    } else if !account::can_control(access) {
        Some(Issue::Permission)
    } else {
        None
    };
    Ok(Profile {
        identity,
        network,
        summary,
        shared,
        blocked,
        automatic,
        runtime,
    })
}

pub(super) fn patch(map: &mut NmSettingsMap, want: bool) -> Result<(), Issue> {
    if !safe_keys(map) || map.contains_key("vpn") {
        return Err(Issue::Complex);
    }
    let conn = map.get_mut("connection").ok_or(Issue::Incomplete)?;
    conn.insert("autoconnect".into(), OwnedVariant::from(want));
    Ok(())
}

/// Compare all non-secret settings, permitting only NM's serialization
/// of the default boolean. A version bump by itself does not prove success.
pub(super) fn unchanged_except_auto(before: &NmSettingsMap, after: &NmSettingsMap) -> bool {
    let Some(a) = before.get("connection") else {
        return false;
    };
    let Some(b) = after.get("connection") else {
        return false;
    };
    let same = |a: &Fields, b: &Fields| {
        a.iter()
            .all(|(k, v)| k == "autoconnect" || b.get(k) == Some(v))
    };
    before.len() == after.len()
        && same(a, b)
        && same(b, a)
        && before
            .iter()
            .all(|(k, v)| k == "connection" || after.get(k) == Some(v))
}

/// NetworkManager records the last activation time and the wireless
/// access points seen during use. These two read-only fields are not
/// connection policy. Never ignore the configured BSSID or its SSID.
pub(super) fn same_runtime_profile(before: &NmSettingsMap, after: &NmSettingsMap) -> bool {
    // NetworkManager updates last-use time and the list of observed APs
    // while associating. Keep comparison strict for every other field, in
    // particular the configured BSSID and all of the security properties.
    let subset = |lhs: &NmSettingsMap, rhs: &NmSettingsMap| {
        lhs.iter().all(|(section, fields)| {
            rhs.get(section).is_some_and(|other| {
                fields.iter().all(|(key, value)| {
                    matches!(
                        (section.as_str(), key.as_str()),
                        ("connection", "timestamp") | ("802-11-wireless", "seen-bssids")
                    ) || other.get(key) == Some(value)
                })
            })
        })
    };
    before.contains_key("connection") && subset(before, after) && subset(after, before)
}
