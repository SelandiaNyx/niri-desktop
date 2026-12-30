//! Wireless views and explicit changes for the existing NetworkManager
//! owner. Opening a card reads its cache only. A selected AP binds one
//! reviewed interface, original SSID bytes and security family. A new
//! connection is private, volatile and never a persistent fallback.

mod agent;
mod catalog;
mod radio;
mod review;
mod session;
mod wire;

#[cfg(test)]
mod tests;

use super::super::{
    super::{
        access::WRITER,
        types_and_encode::{MAX_NM_DEVICES, NM_DEVICE_IFACE},
    },
    Change, Network, NmSettingsMap, Observation, Profile, Route,
    model::{valid_interface, valid_name},
    physical::{AccessPoint, advertised_mac},
};
use super::{
    Broker, Connection, Issue, NM_IFACE, NM_PATH, READ, failure, local, matches_path,
    network::{path, paths},
};
use crate::dbus_services::{
    NetworkStatus, WifiAccessPoint, WifiSecurity, classify_nm_wifi_security,
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::time::timeout;
use zbus::{OwnedObjectPath, OwnedVariant, proxy::MethodFlags};

pub use radio::{RadioChange, RadioReceipt};
pub use review::{Join, Leave, Review};
pub use session::Temporary;
pub use wire::Passphrase;

const WIFI: &str = "802-11-wireless";
const SECURITY: &str = "802-11-wireless-security";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const MAX_APS: usize = 256;
const MAX_RADIOS: usize = 16;

trait Gate {
    async fn local(&self) -> Result<String, Issue>;
}
struct Local;
impl Gate for Local {
    async fn local(&self) -> Result<String, Issue> {
        crate::net_control::can_edit_dns_locally()
            .await
            .map_err(Issue::from)?;
        let account = tokio::task::spawn_blocking(crate::fs_safe::current_username_trusted)
            .await
            .map_err(|_| Issue::Session)?
            .map_err(|_| Issue::Session)?;
        if account.is_empty()
            || account.len() > 256
            || account.contains(':')
            || account.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(Issue::Session);
        }
        Ok(account)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Adapter {
    path: String,
    interface: String,
    udi: String,
    state: u32,
    managed: bool,
    auto: bool,
    active: String,
    current: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Radio {
    bus: String,
    owner: String,
    enabled: bool,
    hardware: bool,
    adapters: Vec<Adapter>,
}

impl Radio {
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn hardware(&self) -> bool {
        self.hardware
    }
    pub fn count(&self) -> usize {
        self.adapters.len()
    }
    pub fn restriction(&self) -> Option<Issue> {
        self.check().err()
    }
    fn check(&self) -> Result<(), Issue> {
        if self.adapters.is_empty() {
            return Err(Issue::NoRadio);
        }
        if !self.hardware {
            return Err(Issue::RadioBlocked);
        }
        if self
            .adapters
            .iter()
            .any(|d| !d.managed || !matches!(d.state, 20 | 30 | 100))
        {
            return Err(Issue::Protected);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Hotspot {
    view: WifiAccessPoint,
    radio: Arc<Radio>,
    adapter: Adapter,
    ap: AccessPoint,
    fresh: bool,
}

impl Hotspot {
    pub fn summary(&self) -> &WifiAccessPoint {
        &self.view
    }
    pub fn interface(&self) -> &str {
        &self.adapter.interface
    }
    pub fn address(&self) -> &str {
        &self.ap.bssid
    }
    pub fn restriction(&self) -> Option<Issue> {
        if !self.radio.hardware {
            Some(Issue::RadioBlocked)
        } else if !self.radio.enabled {
            Some(Issue::WifiOff)
        } else if !self.adapter.managed || !self.adapter.auto {
            Some(Issue::Protected)
        } else if self.view.active && self.adapter.state != 100 {
            Some(Issue::Transition)
        } else if !self.view.active && self.adapter.active != "/" {
            Some(Issue::Occupied)
        } else if !self.view.active && self.adapter.state != 30 {
            Some(Issue::Transition)
        } else if !self.view.active && !self.fresh {
            Some(Issue::NeedsRefresh)
        } else if !matches!(
            self.view.security,
            WifiSecurity::Open | WifiSecurity::Wpa2 | WifiSecurity::Wpa3 | WifiSecurity::Owe
        ) {
            Some(Issue::WifiRestricted)
        } else {
            None
        }
    }
    fn same(&self, next: &Self) -> bool {
        // Signal strength varies continuously. Neither it nor the sort
        // position may select a different radio on the next observation.
        self.ap == next.ap
            && self.adapter == next.adapter
            && self.radio == next.radio
            && self.view.frequency_mhz == next.view.frequency_mhz
            && self.view.active == next.view.active
            && self.view.security == next.view.security
    }
}

pub struct Catalog {
    pub status: NetworkStatus,
    pub radio: Radio,
    pub hotspots: Vec<Hotspot>,
    /// A malformed AP does not turn the list into a false empty state.
    pub incomplete: bool,
}

pub async fn catalog() -> Result<Catalog, Issue> {
    timeout(READ, async {
        let conn = local().await?;
        Broker::open(&conn).await?.catalog().await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

pub(crate) async fn catalog_on(conn: &Connection) -> Result<Catalog, Issue> {
    timeout(READ, async { Broker::open(conn).await?.catalog().await })
        .await
        .map_err(|_| Issue::Timeout)?
}

pub(crate) async fn status_on(conn: &Connection) -> Result<NetworkStatus, Issue> {
    timeout(READ, async {
        let broker = Broker::open(conn).await?;
        let radio = broker.radio().await?;
        broker.status(&radio).await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

pub(crate) async fn summaries_on(conn: &Connection) -> Result<Vec<WifiAccessPoint>, Issue> {
    timeout(READ, async {
        let broker = Broker::open(conn).await?;
        let radio = broker.radio().await?;
        let (items, incomplete) = broker.list_hotspots(&radio).await?;
        if incomplete && items.is_empty() {
            return Err(Issue::Incomplete);
        }
        Ok(items.into_iter().map(|h| h.view).collect())
    })
    .await
    .map_err(|_| Issue::Timeout)?
}
