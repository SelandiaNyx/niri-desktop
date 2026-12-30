//! Capture the active object graph independently of saved settings.
//! Recheck membership before using it. Incomplete active data can change
//! whether a disconnect tears down the current route, so never substitute
//! an empty active list or assume a missing status means disconnected.

use super::super::super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, MAX_NM_DEVICES, NM_ACTIVE_IFACE, NM_DEVICE_IFACE,
};
use super::super::model::{Active, Device};
use super::{Broker, Issue, NM_IFACE, NM_PATH, Network, failure, matches_path};
use crate::net_advanced::NmSavedConnection;
use zbus::{OwnedObjectPath, Proxy};

pub(super) async fn path(p: &Proxy<'_>, prop: &str) -> Result<String, Issue> {
    p.get_property::<OwnedObjectPath>(prop)
        .await
        .map(|v| v.to_string())
        .map_err(failure)
}

pub(super) fn paths(
    raw: Vec<OwnedObjectPath>,
    kind: &str,
    max: usize,
) -> Result<Vec<String>, Issue> {
    if raw.len() > max || raw.iter().any(|p| !matches_path(p.as_str(), kind)) {
        return Err(Issue::Incomplete);
    }
    let mut values: Vec<_> = raw.into_iter().map(|p| p.to_string()).collect();
    values.sort_unstable();
    if values.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Issue::Incomplete);
    }
    Ok(values)
}

#[derive(PartialEq, Eq)]
struct Index {
    primary: String,
    active: Vec<String>,
    devices: Vec<String>,
    enabled: bool,
}

async fn active_paths(nm: &Proxy<'_>) -> Result<Vec<String>, Issue> {
    let active = nm
        .get_property("ActiveConnections")
        .await
        .map_err(failure)?;
    paths(active, "ActiveConnection", MAX_NM_ACTIVE_CONNECTIONS)
}

async fn index(nm: &Proxy<'_>) -> Result<Index, Issue> {
    let active = active_paths(nm).await?;
    let devices = nm.call("GetDevices", &()).await.map_err(failure)?;
    Ok(Index {
        primary: path(nm, "PrimaryConnection").await?,
        enabled: nm
            .get_property("NetworkingEnabled")
            .await
            .map_err(failure)?,
        active,
        devices: paths(devices, "Devices", MAX_NM_DEVICES)?,
    })
}

impl Broker<'_> {
    /// Home and Wi-Fi only need evidence of active tunnels. Do not load
    /// saved maps or probe every physical NIC on their refresh path.
    pub(super) async fn active_summaries(&self) -> Result<Vec<NmSavedConnection>, Issue> {
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let before = active_paths(&nm).await?;
        let mut result = Vec::<NmSavedConnection>::new();
        let mut profiles = std::collections::BTreeSet::new();
        for object in &before {
            let p = self.proxy(object, NM_ACTIVE_IFACE).await?;
            let kind: String = p.get_property("Type").await.map_err(failure)?;
            if kind.is_empty() {
                return Err(Issue::Incomplete);
            }
            if !matches!(kind.as_str(), "vpn" | "wireguard") {
                continue;
            }
            let a = self.active(object).await?;
            if !a.valid()
                || a.kind != kind
                || !profiles.insert(a.profile.clone())
                || result.iter().any(|m| m.uuid.eq_ignore_ascii_case(&a.uuid))
            {
                return Err(Issue::Incomplete);
            }
            if a.state != 2 {
                return Err(Issue::Transition);
            }
            let device = if a.vpn {
                self.vpn_ready(object).await?;
                None
            } else {
                let [path] = a.devices.as_slice() else {
                    return Err(Issue::Incomplete);
                };
                let d = self.device(path).await?;
                if d.active != *object
                    || a.specific != "/"
                    || d.kind != 29
                    || d.state != 100
                    || !super::super::model::valid_interface(&d.name)
                {
                    return Err(Issue::Changed);
                }
                Some(d.name)
            };
            result.push(a.display(device));
        }
        if before != active_paths(&nm).await? {
            return Err(Issue::Changed);
        }
        self.verify().await?;
        Ok(result)
    }

    async fn active(&self, object: &str) -> Result<Active, Issue> {
        let p = self.proxy(object, NM_ACTIVE_IFACE).await?;
        let state = p.get_property("State").await.map_err(failure)?;
        let devices = p.get_property("Devices").await.map_err(failure)?;
        let result = Active {
            path: object.into(),
            profile: path(&p, "Connection").await?,
            name: p.get_property("Id").await.map_err(failure)?,
            kind: p.get_property("Type").await.map_err(failure)?,
            uuid: p.get_property("Uuid").await.map_err(failure)?,
            devices: paths(devices, "Devices", MAX_NM_DEVICES)?,
            state,
            vpn: p.get_property("Vpn").await.map_err(failure)?,
            controller: match path(&p, "Controller").await {
                Err(Issue::Unsupported) => path(&p, "Master").await?,
                other => other?,
            },
            specific: path(&p, "SpecificObject").await?,
            default4: p.get_property("Default").await.map_err(failure)?,
            default6: p.get_property("Default6").await.map_err(failure)?,
        };
        if p.get_property::<u32>("State").await.map_err(failure)? != state {
            return Err(Issue::Changed);
        }
        Ok(result)
    }

    async fn device(&self, object: &str) -> Result<Device, Issue> {
        let p = self.proxy(object, NM_DEVICE_IFACE).await?;
        Ok(Device {
            path: object.into(),
            name: p.get_property("Interface").await.map_err(failure)?,
            kind: p.get_property("DeviceType").await.map_err(failure)?,
            state: p.get_property("State").await.map_err(failure)?,
            managed: p.get_property("Managed").await.map_err(failure)?,
            active: path(&p, "ActiveConnection").await?,
        })
    }

    pub(super) async fn network(&self) -> Result<Network, Issue> {
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let before = index(&nm).await?;
        let mut active = Vec::with_capacity(before.active.len());
        let mut devices = Vec::with_capacity(before.devices.len());
        for object in &before.active {
            let value = match self.active(object).await {
                Ok(value) => value,
                Err(issue @ (Issue::Unsupported | Issue::Unavailable | Issue::Failed)) => {
                    // Some NM builds answer a late Get with UnknownMethod
                    // instead of UnknownObject. Only an actual removal on
                    // the same NM owner permits resampling after the write.
                    let remaining = active_paths(&nm).await?;
                    self.verify().await?;
                    return Err(if remaining.contains(object) {
                        issue
                    } else {
                        Issue::Changed
                    });
                }
                Err(issue) => return Err(issue),
            };
            active.push(value);
        }
        for object in &before.devices {
            devices.push(self.device(object).await?)
        }
        if index(&nm).await? != before {
            return Err(Issue::Changed);
        }
        self.verify().await?;
        let net = Network {
            active,
            devices,
            primary: before.primary,
            enabled: before.enabled,
        };
        net.validate()?;
        Ok(net)
    }
}
