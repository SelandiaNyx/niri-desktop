//! Match the saved object, its current activation and the physical uplink
//! by distinct D-Bus paths. A visible name, device nickname or syntactically
//! valid UUID alone cannot distinguish concurrent activations or a restart.

use super::super::access::{matches_path, uuid_valid};
use super::super::types_and_encode::{nm_active_state_slug, validate_nm_connection_name_dbus};
use super::{Action, Issue, Profile};
use crate::net_advanced::NmSavedConnection;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Identity {
    pub bus: String,
    pub owner: String,
    pub profile: String,
    pub version: u64,
    pub interface: Option<String>,
}

impl Identity {
    pub fn same_target(&self, other: &Self) -> bool {
        self.bus == other.bus
            && self.owner == other.owner
            && self.profile == other.profile
            && self.interface == other.interface
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Device {
    pub path: String,
    pub name: String,
    pub kind: u32,
    pub state: u32,
    pub managed: bool,
    pub active: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Active {
    pub path: String,
    pub profile: String,
    pub name: String,
    pub kind: String,
    pub uuid: String,
    pub devices: Vec<String>,
    pub state: u32,
    pub vpn: bool,
    pub controller: String,
    pub specific: String,
    pub default4: bool,
    pub default6: bool,
}

impl Active {
    pub fn tunnel(&self) -> bool {
        self.kind == "wireguard" || self.kind == "vpn"
    }

    pub fn display(&self, device: Option<String>) -> NmSavedConnection {
        NmSavedConnection {
            name: self.name.clone(),
            uuid: self.uuid.clone(),
            conn_type: self.kind.clone(),
            autoconnect: false,
            device,
            state: Some(nm_active_state_slug(self.state).into()),
            is_active: self.state == 2,
            is_vpn_or_tunnel: self.tunnel(),
        }
    }

    pub fn valid(&self) -> bool {
        matches_path(&self.path, "ActiveConnection")
            && matches_path(&self.profile, "Settings")
            && uuid_valid(&self.uuid)
            && valid_name(&self.name)
            && !self.kind.is_empty()
            && self.vpn == (self.kind == "vpn")
            && matches!(self.state, 1..=4)
    }

    pub fn device_name(&self, network: &Network) -> Option<String> {
        // A plugin VPN usually references its underlying physical device.
        // Never merge two VPN sessions just because they share an uplink.
        if self.vpn {
            return None;
        }
        let [path] = self.devices.as_slice() else {
            return None;
        };
        network.device(path).map(|dev| dev.name.clone())
    }

    pub(super) fn stable_match(&self, next: &Self) -> bool {
        // A VPN taking a default route changes Default/Default6 on the
        // base connection legitimately. No other substitution is allowed.
        let mut normalized = next.clone();
        normalized.default4 = self.default4;
        normalized.default6 = self.default6;
        &normalized == self
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Network {
    pub enabled: bool,
    pub primary: String,
    pub active: Vec<Active>,
    pub devices: Vec<Device>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Route {
    Automatic,
    Direct(super::physical::Direct),
    Tunnel {
        via: String,
        base: String,
        device: String,
        current: Option<String>,
    },
}

impl Route {
    pub fn via(&self) -> Option<&str> {
        match self {
            Self::Automatic => None,
            Self::Direct(d) => Some(&d.via),
            Self::Tunnel { via, .. } => Some(via),
        }
    }
}

pub(super) fn valid_name(name: &str) -> bool {
    validate_nm_connection_name_dbus(name).ok() == Some(name)
}

pub(super) fn valid_interface(value: &str) -> bool {
    !matches!(value, "." | ".." | "lo")
        && !value.contains(':')
        && crate::net_advanced::is_valid_wg_iface(value)
}

impl Network {
    fn device(&self, path: &str) -> Option<&Device> {
        self.devices.iter().find(|item| item.path == path)
    }

    pub fn validate(&self) -> Result<(), Issue> {
        if self.primary != "/" && !self.active.iter().any(|a| a.path == self.primary) {
            return Err(Issue::Changed);
        }
        for (i, d) in self.devices.iter().enumerate() {
            if !matches_path(&d.path, "Devices")
                || d.name.is_empty()
                || self.devices[..i]
                    .iter()
                    .any(|prior| prior.path == d.path || prior.name == d.name)
                || d.active != "/" && !self.active.iter().any(|a| a.path == d.active)
            {
                return Err(Issue::Incomplete);
            }
        }
        for (i, a) in self.active.iter().enumerate() {
            if !a.valid()
                || self.active[..i].iter().any(|prior| {
                    prior.path == a.path
                        || prior.uuid.eq_ignore_ascii_case(&a.uuid)
                        || prior.profile == a.profile
                })
                || a.devices.iter().any(|path| self.device(path).is_none())
            {
                return Err(Issue::Incomplete);
            }
        }
        Ok(())
    }

    pub fn activity(&self, path: &str, uuid: &str) -> Result<Option<&Active>, Issue> {
        let mut found = None;
        for a in &self.active {
            if a.profile == path || a.uuid.eq_ignore_ascii_case(uuid) {
                if found.is_some() || a.profile != path || a.uuid != uuid {
                    return Err(Issue::Changed);
                }
                found = Some(a);
            }
        }
        Ok(found)
    }

    fn base(&self, ignore: &str) -> Result<(&Active, &Device), Issue> {
        // Never infer a base by list order, gateway, DNS or device name.
        // This phase supports one already active, direct, physical uplink.
        let mut other = self
            .active
            .iter()
            .filter(|a| a.profile != ignore && a.kind != "loopback");
        let base = other.next().ok_or(Issue::Protected)?;
        if other.next().is_some()
            || self.primary != base.path
            || base.controller != "/"
            || base.state != 2
        {
            return Err(Issue::Protected);
        }
        let expected = match base.kind.as_str() {
            "802-3-ethernet" => 1,
            "802-11-wireless" => 2,
            _ => return Err(Issue::Protected),
        };
        let [device] = base.devices.as_slice() else {
            return Err(Issue::Protected);
        };
        let dev = self.device(device).ok_or(Issue::Incomplete)?;
        if !dev.managed
            || dev.kind != expected
            || dev.state != 100
            || dev.active != base.path
            || !valid_interface(&dev.name)
        {
            return Err(Issue::Protected);
        }
        Ok((base, dev))
    }

    pub fn same_outside(&self, next: &Self, target: &Profile) -> bool {
        let own = &target.identity.profile;
        let link = target.direct_effect();
        let keep_device = |device: &&Device| {
            link.as_ref().is_none_or(|d| device.path != d.device)
                && (target.summary.conn_type != "wireguard"
                    || target.identity.interface.as_deref() != Some(device.name.as_str()))
        };
        let was_primary = link
            .as_ref()
            .is_some_and(|d| d.current.as_ref() == Some(&self.primary));
        let became_primary = link.is_some()
            && next
                .active
                .iter()
                .any(|a| &a.profile == own && a.path == next.primary);
        self.enabled == next.enabled
            && (self.primary == next.primary || was_primary || became_primary)
            && self
                .devices
                .iter()
                .filter(keep_device)
                .eq(next.devices.iter().filter(keep_device))
            && self.active.iter().filter(|a| &a.profile != own).all(|a| {
                next.active
                    .iter()
                    .find(|b| b.path == a.path)
                    .is_some_and(|b| a.stable_match(b))
            })
            && self.active.iter().filter(|a| &a.profile != own).count()
                == next.active.iter().filter(|a| &a.profile != own).count()
    }
}

impl Profile {
    fn wireguard_device(&self, active: Option<&Active>) -> Result<String, Issue> {
        let name = self
            .identity
            .interface
            .as_deref()
            .filter(|s| valid_interface(s))
            .ok_or(Issue::DeviceSelection)?;
        let matching = self.network.devices.iter().find(|d| d.name == name);
        Ok(match (matching, active) {
            (Some(d), Some(a))
                if d.kind == 29
                    && !a.vpn
                    && a.specific == "/"
                    && d.managed
                    && d.active == a.path
                    && d.state == 100
                    && a.devices.as_slice() == std::slice::from_ref(&d.path) =>
            {
                d.path.clone()
            }
            (Some(d), None) if d.kind == 29 && d.managed && d.active == "/" && d.state == 30 => {
                d.path.clone()
            }
            // NM creates an absent software interface from its
            // explicitly named profile. Refuse an existing device
            // of a different type, owner or activation.
            (None, None) => "/".into(),
            _ => return Err(Issue::DeviceSelection),
        })
    }

    pub(super) fn route(&self, action: Action) -> Result<Route, Issue> {
        if let Some(reason) = self.blocked {
            return Err(reason);
        }
        if self.identity.version == 0 {
            return Err(Issue::Unsupported);
        }
        if self.network.active.iter().any(|a| a.state != 2) {
            return Err(Issue::Transition);
        }
        let active = self
            .network
            .activity(&self.identity.profile, &self.summary.uuid)?;
        if let Action::Automatic(value) = action {
            if let Some(reason) = self.automatic {
                return Err(reason);
            }
            if self.summary.autoconnect == value {
                return Err(Issue::Unchanged);
            }
            // An automatic activation can target a colliding NIC after
            // reboot too. Validate both directions so undo stays possible.
            if self.summary.conn_type == "wireguard" {
                self.wireguard_device(active)?;
            }
            return Ok(Route::Automatic);
        }
        if let Some(reason) = self.runtime {
            return Err(reason);
        }
        if active.is_some() != (action == Action::Disconnect) {
            return Err(Issue::Unchanged);
        }
        if self.is_physical() {
            return self.direct(active);
        }
        if !self.network.enabled || !self.summary.is_vpn_or_tunnel {
            return Err(Issue::DeviceSelection);
        }
        let (base, uplink) = self.network.base(&self.identity.profile)?;
        let device = match self.summary.conn_type.as_str() {
            "vpn" => {
                if let Some(a) = active
                    && (a.specific != base.path
                        || !a.vpn
                        || a.devices.as_slice() != base.devices.as_slice())
                {
                    return Err(Issue::Protected);
                }
                "/".into()
            }
            "wireguard" => self.wireguard_device(active)?,
            _ => return Err(Issue::DeviceSelection),
        };
        if active.is_some_and(|a| a.controller != "/") {
            return Err(Issue::Protected);
        }
        Ok(Route::Tunnel {
            via: uplink.name.clone(),
            base: base.path.clone(),
            device,
            current: active.map(|a| a.path.clone()),
        })
    }
}
