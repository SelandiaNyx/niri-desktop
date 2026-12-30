//! Device selection for explicit activation of a saved Ethernet or Wi-Fi
//! profile. The route names one NM object and never authorizes replacing
//! the connection using a busy device. A direct activation can change
//! DNS, the default route and connectivity even on a secondary NIC.

use super::model::{Active, Device, valid_interface};
use super::{Action, Issue, NmSettingsMap, Profile, Route};

mod wireless;
pub(super) use wireless::{AccessPoint, Wifi, advertised_mac};

#[cfg(test)]
mod tests;

const ETHERNET: &str = "802-3-ethernet";
const WIFI: &str = "802-11-wireless";

/// Turning on sharing, attaching a port or starting a second interface
/// requires different confirmation. Keep those profiles intact.
pub(super) fn simple(map: &NmSettingsMap, kind: &str) -> bool {
    if !matches!(kind, ETHERNET | WIFI)
        || map.keys().any(|key| {
            key != kind
                && !matches!(
                    key.as_str(),
                    "connection"
                        | "802-11-wireless-security"
                        | "ipv4"
                        | "ipv6"
                        | "proxy"
                        | "user"
                        | "ethtool"
                        | "hostname"
                        | "match"
                )
        })
        || kind == ETHERNET && map.contains_key("802-11-wireless-security")
        || kind == WIFI && Wifi::saved(map).is_err()
    {
        return false;
    }
    unshared_ip(map)
}

pub(super) fn unshared_ip(map: &NmSettingsMap) -> bool {
    ["ipv4", "ipv6"].iter().all(|key| {
        map.get(*key).is_none_or(|fields| {
            fields.get("method").is_none_or(|m| {
                matches!(
                    <&str>::try_from(m),
                    Ok("auto" | "dhcp" | "manual" | "link-local" | "disabled" | "ignore")
                )
            })
        })
    })
}

/// Disconnect must not silently erase a live-only DNS or address edit.
/// NM refreshes the use timestamp and observed BSSIDs independently.
/// The saved autoconnect preference controls a future activation. A
/// NO_REAPPLY edit leaves the old boolean in the active snapshot.
pub(super) fn same_applied(saved: &NmSettingsMap, applied: &NmSettingsMap) -> bool {
    let subset = |a: &NmSettingsMap, b: &NmSettingsMap| {
        a.iter().all(|(section, fields)| {
            b.get(section).is_some_and(|other| {
                fields.iter().all(|(k, v)| {
                    matches!(
                        (section.as_str(), k.as_str()),
                        ("connection", "timestamp" | "autoconnect") | (WIFI, "seen-bssids")
                    ) || other.get(k) == Some(v)
                })
            })
        })
    };
    subset(saved, applied) && subset(applied, saved)
}

fn device_type(kind: &str) -> Result<u32, Issue> {
    match kind {
        ETHERNET => Ok(1),
        WIFI => Ok(2),
        _ => Err(Issue::DeviceSelection),
    }
}

/// This plan intentionally contains no route table or settings dictionary.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Direct {
    pub device: String,
    pub via: String,
    pub current: Option<String>,
    pub wireless: bool,
    pub primary: bool,
}

impl Direct {
    /// An explicit disconnect can remove ActiveConnection before carrier is
    /// back. NM reports UNAVAILABLE (20) or DEACTIVATING (110) in this gap.
    /// Keep observing the original managed device only. This never permits
    /// a new connection, nor proves that the requested disconnect succeeded.
    pub fn settling(&self, devices: &[Device]) -> bool {
        self.current.is_some()
            && devices.iter().any(|d| {
                d.path == self.device
                    && d.name == self.via
                    && d.managed
                    && d.kind == if self.wireless { 2 } else { 1 }
                    && d.active == "/"
                    && matches!(d.state, 20 | 110)
            })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub device: String,
    pub udi: String,
    pub available: Vec<String>,
    pub applied: Option<u64>,
    pub wifi: Vec<AccessPoint>,
    /// An unpinned saved profile may roam even with one visible access point.
    pub roaming: bool,
}

impl Binding {
    pub fn specific(&self) -> Result<&str, Issue> {
        // A specific object can guide an activation. It does not impose a
        // persistent BSSID constraint on the supplicant. Request roaming
        // explicitly only when the plan was reviewed at network scope.
        match (self.roaming, self.wifi.as_slice()) {
            (false, []) | (true, [_, ..]) => Ok("/"),
            (false, [ap]) => Ok(&ap.path),
            _ => Err(Issue::AccessPoint),
        }
    }

    pub fn matches(&self, route: &Direct) -> bool {
        self.device == route.device
            && self.wifi.is_empty() != route.wireless
            && self.applied.is_some() == route.current.is_some()
    }

    /// After activation, the applied revision is newly allocated. After
    /// disconnect it must be absent. Only unrelated available profiles
    /// may come and go between these two observations.
    pub fn inverse_of(&self, old: &Self) -> bool {
        self.device == old.device
            && self.udi == old.udi
            && self.applied.is_some() != old.applied.is_some()
            && self.roaming == old.roaming
            && if self.roaming {
                // The inactive side records the reviewed candidates. The
                // live side must be one of those same objects, including
                // the BSSID and security flags. Never guess a new AP on undo.
                let (active, idle) = if self.applied.is_some() {
                    (self, old)
                } else {
                    (old, self)
                };
                matches!(active.wifi.as_slice(), [ap] if idle.wifi.contains(ap))
            } else {
                self.wifi == old.wifi
            }
    }
}

impl Profile {
    pub fn is_physical(&self) -> bool {
        matches!(self.summary.conn_type.as_str(), ETHERNET | WIFI)
    }

    fn selected_device(&self, active: Option<&Active>) -> Result<&Device, Issue> {
        let kind = device_type(&self.summary.conn_type)?;
        // If an unbound saved profile has several compatible interfaces,
        // the choice requires an explicit NIC picker. Do not take the
        // first one, even if the others happen to be connected right now.
        let mut devices = self.network.devices.iter().filter(|d| {
            d.kind == kind
                && d.managed
                && self
                    .identity
                    .interface
                    .as_ref()
                    .is_none_or(|name| name == &d.name)
        });
        let dev = devices.next().ok_or(Issue::DeviceSelection)?;
        if devices.next().is_some() || !valid_interface(&dev.name) {
            return Err(Issue::DeviceSelection);
        }
        match active {
            Some(a)
                if a.devices.as_slice() == std::slice::from_ref(&dev.path)
                    && a.path == dev.active
                    && dev.state == 100
                    && a.state == 2 =>
            {
                Ok(dev)
            }
            None if dev.state == 30 && dev.active == "/" => Ok(dev),
            None if dev.active != "/" => Err(Issue::Occupied),
            _ => Err(Issue::DeviceSelection),
        }
    }

    pub(super) fn direct(&self, active: Option<&Active>) -> Result<Route, Issue> {
        self.network.direct_topology()?;
        let d = self.selected_device(active)?;
        Ok(Route::Direct(Direct {
            device: d.path.clone(),
            via: d.name.clone(),
            wireless: d.kind == 2,
            current: active.map(|a| a.path.clone()),
            primary: active.is_some_and(|a| {
                a.default4
                    || a.default6
                    || a.path == self.network.primary
                    || self
                        .network
                        .active
                        .iter()
                        .all(|b| b.kind == "loopback" || b.path == a.path)
            }),
        }))
    }

    /// Only the selected device and its primary-route role may move. A
    /// separate connection changing identity is always an external edit.
    pub(super) fn direct_effect(&self) -> Option<Direct> {
        if !self.is_physical() {
            return None;
        }
        let action = if self.summary.is_active {
            Action::Disconnect
        } else {
            Action::Connect
        };
        match self.route(action).ok()? {
            Route::Direct(route) => Some(route),
            _ => None,
        }
    }
}

impl super::model::Network {
    pub(super) fn direct_topology(&self) -> Result<(), Issue> {
        if !self.enabled {
            return Err(Issue::Protected);
        }
        // Reject any topology containing a tunnel, controller, dependent
        // port or an unknown uplink. Default-route status alone cannot
        // identify which VPN, VM link or bridge might be affected.
        for a in &self.active {
            if a.kind == "loopback" {
                continue;
            }
            let [object] = a.devices.as_slice() else {
                return Err(Issue::Protected);
            };
            let device = self
                .devices
                .iter()
                .find(|d| d.path == *object)
                .ok_or(Issue::Incomplete)?;
            if a.controller != "/"
                || a.vpn
                || device_type(&a.kind).ok() != Some(device.kind)
                || !device.managed
                || device.state != 100
                || device.active != a.path
                || a.kind == ETHERNET && a.specific != "/"
            {
                return Err(Issue::Protected);
            }
        }
        Ok(())
    }
}
