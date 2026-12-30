//! Display records and offline profile parsing. Mutations require a
//! versioned review in dbus_services::nm_settings::profiles. Kernel status
//! is isolated from profile settings and never asks WireGuard for keys.

mod wireguard;
pub use wireguard::{WireGuardInterfaceInfo, probe_wireguard_interfaces, probe_wireguard_sysfs_in};

use crate::system_ops::SystemOpsError;
use serde::{Deserialize, Serialize};

/// Saved NetworkManager connection profile returned by `nmcli connection show`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NmSavedConnection {
    pub name: String,
    pub uuid: String,
    pub conn_type: String,
    pub autoconnect: bool,
    pub device: Option<String>,
    pub state: Option<String>,
    pub is_active: bool,
    pub is_vpn_or_tunnel: bool,
}

fn split_nmcli_terse_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::with_capacity(6);
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some(':') => current.push(':'),
                Some('\\') => current.push('\\'),
                Some(other) => {
                    current.push('\\');
                    current.push(other);
                }
                None => current.push('\\'),
            },
            ':' => {
                fields.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    fields.push(current);
    fields
}

fn normalize_optional_nm_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "--" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_nm_state_active(state: Option<&str>) -> bool {
    let Some(st) = state else {
        return false;
    };
    let lower = st.trim().to_ascii_lowercase();
    lower == "activated" || lower == "activated (externally)"
}

/// Parse `nmcli -t -f NAME,UUID,TYPE,AUTOCONNECT,DEVICE,STATE connection show` output.
///
/// Properly handles `nmcli -t` escaped colons (`\:`) and backslashes (`\\`), skips synthetic
/// `loopback` entries, and recognizes only VPN and WireGuard profiles.
pub fn parse_nmcli_connections(raw: &str) -> Vec<NmSavedConnection> {
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        let fields = split_nmcli_terse_fields(line);
        if fields.len() < 6 {
            continue;
        }
        let name = fields[0].trim().to_string();
        let uuid = fields[1].trim().to_string();
        let conn_type = fields[2].trim().to_ascii_lowercase();
        if name.is_empty() || uuid.is_empty() || conn_type == "loopback" {
            continue;
        }
        let autoconnect = matches!(
            fields[3].trim().to_ascii_lowercase().as_str(),
            "yes" | "true" | "1"
        );
        let device = normalize_optional_nm_field(&fields[4]);
        let state = normalize_optional_nm_field(&fields[5]);
        let is_active = is_nm_state_active(state.as_deref());
        let is_vpn_or_tunnel = matches!(conn_type.as_str(), "vpn" | "wireguard");

        out.push(NmSavedConnection {
            name,
            uuid,
            conn_type,
            autoconnect,
            device,
            state,
            is_active,
            is_vpn_or_tunnel,
        });
    }

    // Active connections and VPN/physical uplinks first, then alphabetical by profile name.
    out.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.uuid.cmp(&b.uuid))
    });
    out
}

/// Strictly validate an RFC-4122 NetworkManager connection UUID (`8-4-4-4-12` hex digits).
pub fn validate_nm_uuid(uuid: &str) -> Result<String, SystemOpsError> {
    let trimmed = uuid.trim();
    if trimmed.len() != 36 || trimmed.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager UUID format: {uuid:?}"
        )));
    }
    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        let expect_hyphen = matches!(idx, 8 | 13 | 18 | 23);
        if expect_hyphen {
            if b != b'-' {
                return Err(SystemOpsError::Validation(format!(
                    "invalid NetworkManager UUID separator: {uuid:?}"
                )));
            }
        } else if !b.is_ascii_hexdigit() {
            return Err(SystemOpsError::Validation(format!(
                "invalid hex character in NetworkManager UUID: {uuid:?}"
            )));
        }
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Strictly validate a NetworkManager profile name (non-empty, no leading `-` or control chars).
pub fn validate_nm_profile_name(name: &str) -> Result<String, SystemOpsError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || name.starts_with('-')
        || trimmed.starts_with('-')
        || name.contains('\0')
        || name.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(
            "invalid NetworkManager profile name".into(),
        ));
    }
    Ok(trimmed.to_string())
}
