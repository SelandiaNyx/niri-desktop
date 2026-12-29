//! NetworkManager DNS validation and dual-stack preset matching.
//! Service changes, including remote listeners, never enter the DNS path.

use std::net::{IpAddr, Ipv6Addr};

use crate::system_ops::SystemOpsError;

use super::DnsPreset;

pub(super) fn validate_nm_connection_name(connection_name: &str) -> Result<&str, SystemOpsError> {
    let trimmed = connection_name.trim();
    if connection_name.is_empty()
        || trimmed.is_empty()
        || connection_name.len() > 256
        || connection_name.starts_with('-')
        || trimmed.starts_with('-')
        || connection_name.contains('\0')
        // Reject control chars AND canonical 17 Bidi/invisible format chars (matches D-Bus path).
        || connection_name
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection name: {connection_name:?}"
        )));
    }
    Ok(connection_name)
}

fn parse_canonical_ip(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    if let Some((addr, zone)) = trimmed.split_once('%') {
        if zone.is_empty()
            || !zone
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return None;
        }
        return addr.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
    }
    trimmed.parse::<IpAddr>().ok()
}

/// Match an active DNS server list against a built-in [`DnsPreset`] (`None` when custom, router
/// DHCP, unparseable, or leaking an ISP IPv6 resolver alongside a preset's IPv4 addresses).
pub fn detect_matching_dns_preset(dns_servers: &[String]) -> Option<DnsPreset> {
    let mut v4: Vec<IpAddr> = Vec::new();
    let mut v6: Vec<IpAddr> = Vec::new();
    for raw in dns_servers {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ip = parse_canonical_ip(trimmed)?;
        match ip {
            IpAddr::V4(_) => v4.push(ip),
            IpAddr::V6(_) => v6.push(ip),
        }
    }
    if v4.is_empty() && v6.is_empty() {
        return None;
    }

    for preset in [
        DnsPreset::Cloudflare,
        DnsPreset::Quad9,
        DnsPreset::Google,
        DnsPreset::AliDns,
    ] {
        let exp_v4: Vec<IpAddr> = preset
            .ipv4_servers()
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        let exp_v6: Vec<IpAddr> = preset
            .ipv6_servers()
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        let v4_ok = if v4.is_empty() {
            true
        } else {
            !exp_v4.is_empty() && v4[0] == exp_v4[0] && v4.iter().all(|ip| exp_v4.contains(ip))
        };
        let v6_ok = if v6.is_empty() {
            true
        } else if v4.is_empty() {
            !exp_v6.is_empty() && v6[0] == exp_v6[0] && v6.iter().all(|ip| exp_v6.contains(ip))
        } else {
            v6.iter().all(|ip| exp_v6.contains(ip))
        };
        if v4_ok && v6_ok {
            return Some(preset);
        }
    }
    None
}

/// Build validated `nmcli` arguments for updating BOTH IPv4 and IPv6 DNS settings on
/// `connection_name` so dual-stack hosts do not leak DNS queries over ISP IPv6 nameservers
/// when a custom DNS preset is active.
pub fn build_nmcli_dns_modify_args(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<Vec<String>, SystemOpsError> {
    let valid_conn = validate_nm_connection_name(connection_name)?;
    let servers = preset.ipv4_servers();
    let v6_servers = preset.ipv6_servers();
    let (dns_value, v6_dns_value, ignore_auto_dns) = if servers.is_empty() {
        (String::new(), String::new(), "no")
    } else {
        (servers.join(" "), v6_servers.join(" "), "yes")
    };
    Ok(vec![
        "connection".to_string(),
        "modify".to_string(),
        "id".to_string(),
        valid_conn.to_string(),
        "ipv4.dns".to_string(),
        dns_value,
        "ipv4.ignore-auto-dns".to_string(),
        ignore_auto_dns.to_string(),
        "ipv6.dns".to_string(),
        v6_dns_value,
        "ipv6.ignore-auto-dns".to_string(),
        ignore_auto_dns.to_string(),
    ])
}
