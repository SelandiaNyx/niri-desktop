//! A saved Wi-Fi profile is not an access point. Compare the original
//! SSID octets, optional pinned BSSID and negotiated security family.
//! Do not request a scan, accept a look-alike SSID or fetch PSK material.

use super::super::{Issue, NmSettingsMap, model::valid_name};
use std::collections::HashMap;
use zbus::OwnedVariant;

#[derive(Clone, PartialEq, Eq)]
pub(in super::super) struct AccessPoint {
    pub path: String,
    pub ssid: String,
    pub bssid: String,
    pub flags: u32,
    pub wpa: u32,
    pub rsn: u32,
}

enum Protection {
    Open,
    Personal,
    Sae,
    Owe,
}

pub(in super::super) struct Wifi {
    ssid: String,
    bssid: Option<String>,
    protection: Protection,
}

fn bytes(fields: &HashMap<String, OwnedVariant>, key: &str) -> Result<Vec<u8>, Issue> {
    fields
        .get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        .ok_or(Issue::Complex)
}

fn address(bytes: &[u8]) -> Result<String, Issue> {
    let [a, b, c, d, e, f] = bytes else {
        return Err(Issue::AccessPoint);
    };
    if a & 1 != 0 || bytes.iter().all(|b| *b == 0) {
        return Err(Issue::AccessPoint);
    }
    Ok(format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}"))
}

pub(in super::super) fn advertised_mac(value: &str) -> Result<String, Issue> {
    if value.len() != 17 || !value.is_ascii() {
        return Err(Issue::AccessPoint);
    }
    let bytes: Vec<u8> = value
        .split(':')
        .filter(|s| s.len() == 2)
        .map(|s| u8::from_str_radix(s, 16).map_err(|_| Issue::AccessPoint))
        .collect::<Result<_, _>>()?;
    let mac = address(&bytes)?;
    if !mac.eq_ignore_ascii_case(value) {
        return Err(Issue::AccessPoint);
    }
    Ok(mac)
}

impl Wifi {
    pub fn saved(map: &NmSettingsMap) -> Result<Self, Issue> {
        let fields = map.get("802-11-wireless").ok_or(Issue::Complex)?;
        let ssid = String::from_utf8(bytes(fields, "ssid")?).map_err(|_| Issue::Complex)?;
        if !valid_name(&ssid)
            || ssid.len() > 32
            || fields
                .get("hidden")
                .is_some_and(|v| !matches!(bool::try_from(v), Ok(false)))
        {
            return Err(Issue::Complex);
        }
        let bssid = fields
            .contains_key("bssid")
            .then(|| address(&bytes(fields, "bssid")?))
            .transpose()?;
        let protection = match map.get("802-11-wireless-security") {
            None if !fields.contains_key("security") => Protection::Open,
            Some(sec) => match sec.get("key-mgmt").and_then(|v| <&str>::try_from(v).ok()) {
                Some("wpa-psk") => Protection::Personal,
                Some("sae") => Protection::Sae,
                Some("owe") => Protection::Owe,
                _ => return Err(Issue::Complex),
            },
            _ => return Err(Issue::Complex),
        };
        Ok(Self {
            ssid,
            bssid,
            protection,
        })
    }

    pub fn matching(&self, raw: &[u8]) -> bool {
        raw == self.ssid.as_bytes()
    }

    pub fn candidate(
        &self,
        path: String,
        bssid: &str,
        flags: u32,
        wpa: u32,
        rsn: u32,
        mode: u32,
    ) -> Result<Option<AccessPoint>, Issue> {
        let bssid = advertised_mac(bssid)?;
        if self.bssid.as_ref().is_some_and(|b| b != &bssid) {
            return Ok(None);
        }
        // NM_802_11_MODE_INFRA, PRIVACY, KEY_MGMT_PSK, SAE and OWE.
        // WEP, legacy WPA and enterprise/network-agent settings require
        // independent review paths. Never silently fall back to open.
        let privacy = flags & 1 != 0;
        let accepted = match self.protection {
            Protection::Open => !privacy && wpa == 0 && rsn == 0,
            Protection::Personal => privacy && rsn & (0x100 | 0x400) != 0,
            Protection::Sae => privacy && rsn & 0x400 != 0,
            Protection::Owe => privacy && rsn & 0x800 != 0,
        };
        if mode != 2 || !accepted {
            return Err(Issue::AccessPoint);
        }
        Ok(Some(AccessPoint {
            path,
            ssid: self.ssid.clone(),
            bssid,
            flags,
            wpa,
            rsn,
        }))
    }
}
