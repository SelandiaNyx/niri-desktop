//! Read-only NetworkManager D-Bus device and saved connection probing.

use std::collections::HashMap;

use zbus::{OwnedObjectPath,OwnedVariant};
use super::access::{Server,matches_path};
use crate::dbus_services::passive::connect_local;

use super::super::sanitize_display_text;
use super::types_and_encode::{
    MAX_NM_CONN_NAME_CHARS, MAX_NM_DEVICES, MAX_NM_DNS_SERVERS,
    MAX_NM_FIELD_CHARS, NM_ACTIVE_IFACE,
    NM_DEVICE_IFACE, NM_IFACE, NM_IP4_IFACE, NM_IP6_IFACE, NM_PATH, NM_PROBE_TIMEOUT,
    classify_nm_dbus_err, extract_address_data,
    extract_nameserver_data, ipv6_nameservers, is_valid_obj_path,
    nm_device_state_slug, nm_device_type_slug,
};
use crate::net_control::NetworkInterfaceSummary;
use crate::system_ops::SystemOpsError;

/// Probe active/known NetworkManager devices over system D-Bus (zero `nmcli` spawns).
pub async fn probe_nm_devices_dbus() -> Result<Vec<NetworkInterfaceSummary>, SystemOpsError> {
    tokio::time::timeout(NM_PROBE_TIMEOUT, async {
        let unavailable = || SystemOpsError::CommandFailed("NetworkManager unavailable or changed".into());
        let conn=connect_local().await.map_err(|_|unavailable())?;
        let server=Server::open(&conn).await.map_err(|_|unavailable())?;
        let nm=server.service.proxy(NM_PATH,NM_IFACE).await.map_err(|_|unavailable())?;
        let dev_paths: Vec<OwnedObjectPath> = nm
            .call("GetDevices", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetDevices"))?;

        let mut out = Vec::new();
        if dev_paths.len() > MAX_NM_DEVICES {return Err(unavailable());}
        for dpath in dev_paths {
            if !matches_path(dpath.as_str(), "Devices") {return Err(unavailable());}
            let Ok(dev) = server.service.proxy(dpath.as_str(), NM_DEVICE_IFACE).await else {
                continue;
            };
            let device = sanitize_display_text(
                &dev.get_property::<String>("Interface")
                    .await
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
            if device.is_empty() || device == "lo" {
                continue;
            }
            let dev_type: u32 = dev.get_property("DeviceType").await.unwrap_or(0);
            let state_num: u32 = dev.get_property("State").await.unwrap_or(0);
            let hw_addr = sanitize_display_text(
                &dev.get_property::<String>("HwAddress")
                    .await
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
            let mac = (!hw_addr.is_empty()).then_some(hw_addr);

            let connection = match dev
                .get_property::<OwnedObjectPath>("ActiveConnection")
                .await
            {
                Ok(apath) if is_valid_obj_path(&apath) => {
                    if let Ok(ap) = server.service.proxy(apath.as_str(), NM_ACTIVE_IFACE).await
                    {
                        sanitize_display_text(
                            &ap.get_property::<String>("Id").await.unwrap_or_default(),
                            MAX_NM_CONN_NAME_CHARS,
                        )
                    } else {
                        String::new()
                    }
                }
                _ => String::new(),
            };

            let mut ipv4_addrs = Vec::new();
            let mut gateway = None;
            let mut dns_servers = Vec::new();
            if let Ok(ip4_path) = dev.get_property::<OwnedObjectPath>("Ip4Config").await
                && is_valid_obj_path(&ip4_path)
                && let Ok(ip4) = server.service.proxy(ip4_path.as_str(), NM_IP4_IFACE).await
            {
                if let Ok(addrs) = ip4
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("AddressData")
                    .await
                {
                    ipv4_addrs = extract_address_data(addrs);
                }
                if let Ok(gw) = ip4.get_property::<String>("Gateway").await {
                    let clean_gw = sanitize_display_text(&gw, MAX_NM_FIELD_CHARS);
                    if !clean_gw.is_empty() {
                        gateway = Some(clean_gw);
                    }
                }
                if let Ok(ns) = ip4
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("NameserverData")
                    .await
                {
                    for s in extract_nameserver_data(ns) {
                        if dns_servers.len() >= MAX_NM_DNS_SERVERS {
                            break;
                        }
                        if !dns_servers.contains(&s) {
                            dns_servers.push(s);
                        }
                    }
                }
            }

            let mut ipv6_addrs = Vec::new();
            if let Ok(ip6_path) = dev.get_property::<OwnedObjectPath>("Ip6Config").await
                && is_valid_obj_path(&ip6_path)
                && let Ok(ip6) = server.service.proxy(ip6_path.as_str(), NM_IP6_IFACE).await
            {
                if let Ok(addrs) = ip6
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("AddressData")
                    .await
                {
                    ipv6_addrs = extract_address_data(addrs);
                }
                if let Some(ns) = ipv6_nameservers(&ip6).await {
                    for s in ns.into_iter().map(|ip| ip.to_string()) {
                        if dns_servers.len() >= MAX_NM_DNS_SERVERS {
                            break;
                        }
                        if !dns_servers.contains(&s) {
                            dns_servers.push(s);
                        }
                    }
                }
            }

            out.push(NetworkInterfaceSummary {
                device,
                kind: nm_device_type_slug(dev_type).to_string(),
                state: nm_device_state_slug(state_num).to_string(),
                connection,
                ipv4_addrs,
                ipv6_addrs,
                gateway,
                dns_servers,
                mac,
            });
        }
        server.service.verify().await.map_err(|_|unavailable())?;
        Ok(out)
    })
    .await
    .map_err(|_| SystemOpsError::CommandFailed("timed out probing NetworkManager devices".into()))?
}
