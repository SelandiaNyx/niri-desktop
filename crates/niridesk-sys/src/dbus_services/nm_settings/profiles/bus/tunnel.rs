//! Observe one active uplink plus the selected tunnel. A VPN plugin uses
//! the uplink's active object. A WireGuard activation owns a separate
//! software device, whose live settings can differ from the saved profile.
//! Retain only identity and revision evidence across confirmation.

use super::super::super::types_and_encode::NM_DEVICE_IFACE;
use super::super::{Route, model::Device, physical::same_applied, policy::safe_keys};
use super::{Broker, Issue, NmSettingsMap, Profile, failure, network::path};

const VPN_CONNECTION: &str = "org.freedesktop.NetworkManager.VPN.Connection";
const VPN_ACTIVATED: u32 = 5;

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    device: String,
    udi: String,
}

#[derive(Clone, PartialEq, Eq)]
enum Endpoint {
    Plugin,
    WireGuard {
        device: Option<Stamp>,
        applied: Option<u64>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(in super::super) struct TunnelProof {
    base: Stamp,
    current: Option<String>,
    endpoint: Endpoint,
}

impl TunnelProof {
    pub(in super::super) fn inverse_of(&self, prior: &Self) -> bool {
        if self.base != prior.base || self.current.is_some() == prior.current.is_some() {
            return false;
        }
        match (&self.endpoint, &prior.endpoint) {
            (Endpoint::Plugin, Endpoint::Plugin) => true,
            (
                Endpoint::WireGuard { device: after, .. },
                Endpoint::WireGuard { device: before, .. },
            ) => {
                // NM may create or remove the software device. A replacement
                // of an existing object in-place cannot establish an inverse.
                after.is_none() || before.is_none() || after == before
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub(in super::super) fn fixture(profile: &Profile, route: &Route) -> Result<Self, Issue> {
        let Route::Tunnel {
            base,
            current,
            device,
            ..
        } = route
        else {
            return Err(Issue::DeviceSelection);
        };
        let stamp = |path: &str| Stamp {
            device: path.into(),
            udi: format!("fixture-{path}"),
        };
        let endpoint = match profile.summary.conn_type.as_str() {
            "vpn" => Endpoint::Plugin,
            "wireguard" => Endpoint::WireGuard {
                device: (device != "/").then(|| stamp(device)),
                applied: current.as_ref().map(|_| 1),
            },
            _ => return Err(Issue::DeviceSelection),
        };
        Ok(Self {
            base: stamp(base),
            current: current.clone(),
            endpoint,
        })
    }
}

impl Broker<'_> {
    /// The common ActiveConnection.State alone cannot prove a plugin has
    /// completed its own IP configuration. Never probe this API on WireGuard.
    pub(super) async fn vpn_ready(&self, object: &str) -> Result<(), Issue> {
        let vpn = self.proxy(object, VPN_CONNECTION).await?;
        match vpn.get_property::<u32>("VpnState").await.map_err(failure)? {
            VPN_ACTIVATED => Ok(()),
            1..=4 => Err(Issue::Transition),
            _ => Err(Issue::Changed),
        }
    }

    async fn stamp(&self, device: &Device) -> Result<Stamp, Issue> {
        let dev = self.proxy(&device.path, NM_DEVICE_IFACE).await?;
        let udi: String = dev.get_property("Udi").await.map_err(failure)?;
        if udi.is_empty()
            || udi.len() > 4096
            || !dev.get_property::<bool>("Real").await.map_err(failure)?
            || !dev.get_property::<bool>("Managed").await.map_err(failure)?
            || dev
                .get_property::<String>("Interface")
                .await
                .map_err(failure)?
                != device.name
            || dev
                .get_property::<u32>("DeviceType")
                .await
                .map_err(failure)?
                != device.kind
            || dev.get_property::<u32>("State").await.map_err(failure)? != device.state
            || path(&dev, "ActiveConnection").await? != device.active
        {
            return Err(Issue::Changed);
        }
        Ok(Stamp {
            device: device.path.clone(),
            udi,
        })
    }

    async fn wireguard(
        &self,
        device: &Device,
        saved: &NmSettingsMap,
        current: Option<&str>,
    ) -> Result<Endpoint, Issue> {
        if device.kind != 29 || device.active != current.unwrap_or("/") {
            return Err(Issue::DeviceSelection);
        }
        let stamp = self.stamp(device).await?;
        let applied = if current.is_some() {
            // Device.Reapply does not have to change the saved VersionId.
            // A disconnect followed by a saved activation would lose e.g.
            // temporary DNS. Refuse it and never fetch any private keys.
            let dev = self.proxy(&device.path, NM_DEVICE_IFACE).await?;
            let (live, revision): (NmSettingsMap, u64) = dev
                .call("GetAppliedConnection", &(0_u32,))
                .await
                .map_err(failure)?;
            if revision == 0 || !safe_keys(&live) || !same_applied(saved, &live) {
                return Err(Issue::Volatile);
            }
            if self.stamp(device).await? != stamp {
                return Err(Issue::Changed);
            }
            Some(revision)
        } else {
            None
        };
        Ok(Endpoint::WireGuard {
            device: Some(stamp),
            applied,
        })
    }

    pub(in super::super) async fn tunnel_proof(
        &self,
        target: &Profile,
        route: &Route,
        settings: &NmSettingsMap,
    ) -> Result<TunnelProof, Issue> {
        let Route::Tunnel {
            base,
            current,
            device,
            ..
        } = route
        else {
            return Err(Issue::DeviceSelection);
        };
        let find = |path: &str| {
            target
                .network
                .devices
                .iter()
                .find(|d| d.path == path)
                .ok_or(Issue::Changed)
        };
        let uplink = target
            .network
            .active
            .iter()
            .find(|a| &a.path == base)
            .ok_or(Issue::Changed)?;
        let [path] = uplink.devices.as_slice() else {
            return Err(Issue::Changed);
        };
        let base = self.stamp(find(path)?).await?;
        let endpoint = match target.summary.conn_type.as_str() {
            "vpn" if device == "/" => {
                if let Some(object) = current {
                    self.vpn_ready(object).await?;
                }
                Endpoint::Plugin
            }
            "wireguard" if device == "/" && current.is_none() => Endpoint::WireGuard {
                device: None,
                applied: None,
            },
            "wireguard" => {
                self.wireguard(find(device)?, settings, current.as_deref())
                    .await?
            }
            _ => return Err(Issue::DeviceSelection),
        };
        self.verify().await?;
        Ok(TunnelProof {
            base,
            current: current.clone(),
            endpoint,
        })
    }
}
