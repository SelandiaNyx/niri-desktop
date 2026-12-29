//! Read and validate only the explicitly selected profile and applied
//! connection. NM omits secrets in these two dictionaries. Never ask the
//! secrets agent, log a dictionary, or retain one in the review or undo.

use std::collections::HashMap;
use std::net::IpAddr;
use zbus::{OwnedObjectPath, OwnedVariant, Proxy};

use super::super::super::types_and_encode::{
    MAX_NM_DNS_SERVERS, NM_CONN_IFACE, NM_IP4_IFACE, NM_IP6_IFACE, NmSettingsMap, ipv6_nameservers,
};
use super::super::transaction::Observation;
use super::super::{DnsPolicy, DnsReview, Effective, Record};
use super::{Broker, DnsDevice, DnsIssue, NM_DEVICE_IFACE, NM_IFACE, NM_PATH, failure};

pub(in super::super) fn inspect_settings(
    device: &DnsDevice,
    map: &NmSettingsMap,
) -> Result<DnsPolicy, DnsIssue> {
    let metadata = map.get("connection").ok_or(DnsIssue::Unknown)?;
    let get = |name: &str| metadata.get(name).and_then(|v| <&str>::try_from(v).ok());
    if get("id") != Some(&device.name)
        || get("uuid") != Some(&device.uuid)
        || get("type") != Some(&device.kind)
        || get("interface-name").is_some_and(|s| s != device.interface)
    {
        return Err(DnsIssue::Changed);
    }
    // Refuse controller ports, tunnels and non-default resolver transports.
    // A public preset would not be a meaningful preview for these cases.
    if ["controller", "master", "port-type", "slave-type"]
        .iter()
        .any(|k| metadata.contains_key(*k))
        || metadata
            .get("dns-over-tls")
            .is_some_and(|v| !matches!(i32::try_from(v), Ok(-1 | 0)))
    {
        return Err(DnsIssue::Complex);
    }
    if map.len() > 48 || map.values().any(|s| s.len() > 512) {
        return Err(DnsIssue::Unknown);
    }
    for (section, keys) in map {
        if matches!(
            section.as_str(),
            "vpn" | "wireguard" | "gsm" | "ppp" | "pppoe" | "802-1x" | "bridge-port" | "bond-port"
        ) {
            return Err(DnsIssue::Complex);
        }
        // A secret flag is public policy, a secret value must never be
        // echoed back. Even a malformed peer cannot make it into an update.
        if keys.keys().any(|k| {
            let name = k.to_ascii_lowercase();
            !name.ends_with("-flags")
                && (name.contains("password")
                    || name.contains("secret")
                    || name.starts_with("wep-key") && name != "wep-key-type"
                    || matches!(
                        name.as_str(),
                        "psk" | "pin" | "private-key" | "preshared-key"
                    ))
        }) {
            return Err(DnsIssue::Complex);
        }
    }
    DnsPolicy::read(map)
}

fn version_at_least(raw: &str, required: u32) -> bool {
    let mut parts = raw.split('.');
    let major = parts.next().and_then(|v| v.parse::<u32>().ok());
    let minor = parts.next().and_then(|v| v.parse::<u32>().ok());
    matches!((major,minor),(Some(1),Some(v)) if v>=required)
}

pub(in super::super) fn allowed(
    rights: &HashMap<String, String>,
    saved: Option<&NmSettingsMap>,
) -> bool {
    let permitted = |key: &str| matches!(rights.get(key).map(String::as_str), Some("yes" | "auth"));
    let Some(map) = saved else {
        return permitted("org.freedesktop.NetworkManager.network-control");
    };
    // Mirror NM's get_update_modify_permission. The DNS patch cannot
    // change the ACL, so both permission lists must have the same size.
    // A shared profile must never borrow the permission for a private one.
    let Some(connection) = map.get("connection") else {
        return false;
    };
    let count = if let Some(raw) = connection.get("permissions") {
        let Some(users) = raw
            .try_clone()
            .ok()
            .and_then(|v| Vec::<String>::try_from(v).ok())
        else {
            return false;
        };
        if users.len() > 512
            || users.iter().any(|s| {
                let Some(name) = s.strip_prefix("user:") else {
                    return true;
                };
                let name = name.strip_suffix(':').unwrap_or(name);
                name.is_empty() || name.contains(':') || name.chars().any(char::is_control)
            })
        {
            return false;
        }
        users.len()
    } else {
        0
    };
    if count == 1 {
        permitted("org.freedesktop.NetworkManager.settings.modify.own")
    } else {
        permitted("org.freedesktop.NetworkManager.settings.modify.system")
    }
}

impl Broker<'_> {
    async fn addresses(&self, dev: &Proxy<'_>) -> Option<Effective> {
        let mut ips = Effective::default();
        for (key, iface, v4) in [
            ("Ip4Config", NM_IP4_IFACE, true),
            ("Ip6Config", NM_IP6_IFACE, false),
        ] {
            let path: OwnedObjectPath = dev.get_property(key).await.ok()?;
            if path.as_str() == "/" {
                continue;
            }
            ips.active[usize::from(!v4)] = true;
            let proxy = self.proxy(path.as_str(), iface).await.ok()?;
            if !v4 {
                let servers = ipv6_nameservers(&proxy).await?;
                ips.servers.extend(servers.into_iter().map(IpAddr::V6));
                continue;
            }
            let raw: Vec<HashMap<String, OwnedVariant>> =
                proxy.get_property("NameserverData").await.ok()?;
            if raw.len() > MAX_NM_DNS_SERVERS {
                return None;
            }
            for item in raw {
                let address = <&str>::try_from(item.get("address")?)
                    .ok()?
                    .parse::<IpAddr>()
                    .ok()?;
                if address.is_ipv4() != v4 {
                    return None;
                }
                ips.servers.push(address);
            }
        }
        Some(ips)
    }

    pub(in super::super) async fn observe(
        &self,
        device: &DnsDevice,
    ) -> Result<Observation, DnsIssue> {
        self.selected(device).await?;
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let version: String = nm.get_property("Version").await.map_err(failure)?;
        // Update2(version-id) and the public profile VersionId arrived in
        // 1.44. Reapply's preserve-external-IP flag predates this floor.
        if !version_at_least(&version, 44) {
            return Err(DnsIssue::Unsupported);
        }
        let rights: HashMap<String, String> =
            nm.call("GetPermissions", &()).await.map_err(failure)?;
        let profile = self.proxy(&device.profile, NM_CONN_IFACE).await?;
        let dev = self.proxy(&device.device, NM_DEVICE_IFACE).await?;
        let saved_revision: u64 = profile.get_property("VersionId").await.map_err(failure)?;
        let volatile: bool = profile.get_property("Unsaved").await.map_err(failure)?;
        let flags: u32 = profile.get_property("Flags").await.map_err(failure)?;
        let saved: NmSettingsMap = profile.call("GetSettings", &()).await.map_err(failure)?;
        let (live, revision): (NmSettingsMap, u64) = dev
            .call("GetAppliedConnection", &(0_u32,))
            .await
            .map_err(failure)?;
        if saved_revision == 0 || revision == 0 {
            return Err(DnsIssue::Unsupported);
        }
        let live_state = Record {
            version: revision,
            policy: inspect_settings(device, &live)?,
            blocked: (!allowed(&rights, None)).then_some(DnsIssue::Permission),
        };
        let mut saved_state = Record {
            version: saved_revision,
            policy: inspect_settings(device, &saved)?,
            blocked: (!allowed(&rights, Some(&saved))).then_some(DnsIssue::Permission),
        };
        if volatile || flags != 0 {
            saved_state.blocked = Some(DnsIssue::Unsaved);
        }
        let effective = self.addresses(&dev).await;
        let mut live_state = live_state;
        if effective.as_ref().is_none_or(|e| !e.active.contains(&true)) {
            live_state.blocked = Some(DnsIssue::Unknown);
        }
        // Fence all reads. A profile edit and an activation are independent
        // events. Neither can silently redirect the other's update.
        if profile
            .get_property::<u64>("VersionId")
            .await
            .map_err(failure)?
            != saved_revision
        {
            return Err(DnsIssue::Changed);
        }
        let (_, current): (NmSettingsMap, u64) = dev
            .call("GetAppliedConnection", &(0_u32,))
            .await
            .map_err(failure)?;
        if current != revision {
            return Err(DnsIssue::Changed);
        }
        self.selected(device).await?;
        Ok(Observation {
            review: DnsReview {
                device: device.clone(),
                states: [live_state, saved_state],
                effective,
                guard: None,
            },
            maps: [live, saved],
        })
    }
}
